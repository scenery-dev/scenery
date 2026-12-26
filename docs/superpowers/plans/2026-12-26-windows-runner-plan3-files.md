# Windows Runner, Plan 3 of 5: Files Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** On Windows x64, a signed-in runner delivers, updates, drifts, revokes and removes skills through directory junctions (or a pruned copy when a junction cannot be made), hashes a skill exactly as macOS and Linux do, replaces files other programs hold open without losing their access list, and sends every upload with the home folder, account name, SIDs and computer name masked. Client config files (MCP entries, plugins, the wire loop) stay held for Plan 4; `scenery uninstall` stays held for Plan 5.

**Architecture:** A few `scenery-core` modules become the only way the runner touches the file system for the risky operations: `home` (the home folder, with a debug-only test seam that also moves the data folder), `path_key` (one stored and comparable form of a path), `reparse` (what a path is, without following it), `fs_retry` (bounded retry on sharing violations, read-only cleared), `links` (junctions on Windows, symlinks on Unix) and `exec_bit` (the executable bit as a `state.db` record on Windows). Masking gets a Windows context and a last-step upload guard. Clippy's `disallowed-methods` keeps raw `dirs::home_dir`, `rename`, `remove_dir_all`, `canonicalize` and `symlink` out of product code. Only after masking is golden-tested are the Plan 2 holds lifted, and then only for skill-folder work: config-file work moves behind a narrower hold Plan 4 lifts, and the free-mode and Mac-app commands are refused for good.

**Tech Stack:** Rust 1.99.0 (pinned), `windows-sys` 0.61, `unicode-normalization` (already a dependency), clippy `disallowed-methods`, mockito, pytest through `make test` (backend), CloudFormation (`scenery-backend/infra/windows-testbox.yaml`), the EC2 build box `scenery-wintest` and the Windows 11 ARM64 VM `scenerywin`.

**Spec:** `docs/superpowers/specs/2026-12-06-windows-runner-design.md`, including its Findings, amended by `docs/superpowers/specs/2026-12-21-windows-tray-icon-design.md` and by Task 1 of this plan (the product owner's answers of 2026-12-26). This plan covers "Order of work" step 4: design section 5, section 6, section 7 and the masking half of section 12. Plans 1 and 2 are done; this plan starts at `main` as of `cc80c43`.

## Order against the other plans

Plan 2 and the tray plan have landed: the workspace has 8 crates (`scenery-agent` and `scenery_ipc::change_event` are on main). Since Plan 2, `cee8c9e` changed skill removal: `pusher::remove_skill_inner` deletes `~/.agents/skills/<slug>` only when `marker::proves_own_dir` holds (the marker row and a sidecar naming the install, or a tree exactly as recorded); every removal test in this plan states which proof applies.

When this plan lands, Plan 4 (Clients) may assume: `scenery_core::home::home_dir()` is the one home folder (`scenery-mcp/src/setup.rs` and `scenery-cli/src/uninstall.rs` already read it); `write_atomic` replaces a client config with `ReplaceFileW`, keeps its access list and retries sharing violations; `scenery_core::links` makes junctions; `path_key::same_place` compares paths; every upload is masked and guarded on Windows; `scenery_core::platform::require_client_config_ready` holds every config-file writer, the MCP and plugin events, `mcp setup`/`remove`, `plugin uninstall`, `migrate rollback` and the legacy `uninstall_claude_skills` clean-up, and is Plan 4's to remove; the wire loop stays off on Windows. Plan 4 also owns: Antigravity through a junction (design section 6 verify item; which Antigravity product the pilot means is still open), the Windows hostname and machine identity sources (the device label in the portal), and Windows equivalents of the revoke sweep's macOS and Linux client roots. Plan 5 (Package) may assume `links::remove_link` and `fs_retry::remove_dir_all` for removal, and owns `scenery uninstall`, which stays held by `require_package_ready`.

## Global Constraints

- Target `x86_64-pc-windows-msvc`, Windows 10 22H2 and Windows 11. Windows 10 stays untested for now (owner, 2026-12-21).
- Static C runtime; no VC++ redistributable, no PowerShell module, no .NET, no Developer Mode.
- Windows API calls go through `windows-sys` 0.61 only; a new feature goes on the crate's existing `cfg(windows)` dependency line. No new crate.
- Nothing changes for macOS and Linux users, except the two changes the owner approved on 2026-12-26: Copy-mode link backups are pruned to the newest three on every platform (Task 22), and a catalog skill whose folder name differs from the user's own folder only by case is not installed, on every platform (Task 23). Tree hashes computed on Unix stay byte-identical; Unix upload bodies stay byte-identical; the full Unix suite stays green after every task.
- No silent degradation: an unfinished Windows path returns `scenery_core::platform::WINDOWS_NOT_READY`, a permanently refused one returns `NOT_OFFERED_ON_WINDOWS`. A `cfg(not(unix))` branch that quietly does less is a bug this plan removes where it finds one.
- No username, home path, SID-bearing string or computer name is uploaded unmasked from Windows. The account name is masked only inside file paths and free-text error fields, never inside tool names, slugs or keys (owner answer 7). The computer name is allowed only as the device label at registration (owner answer 1; Windows sends `unknown` there until Plan 4). Text that still leaks after masking is cut and the rest sent, with a local log line (owner answer 8). Values kept in `state.db` and local logs stay absolute.
- Held uploads are released only in Task 12, after masking (Tasks 8 and 9), the backend (Task 10) and the guard (Task 11) have landed. A revoke recorded while the client files gate was closed is applied by the first sweep after it opens (Task 27).
- Nothing reached through a reparse point inside a skill tree, or at the link path itself, is written, moved, deleted or has its access list changed through the link: a link is handled as a link. A non-link reparse point (cloud placeholder, dedup, app alias) is never read for content, copied or deleted; a removal that meets one moves the whole tool folder into Scenery's backups (owner answer 5). Folders above the skills roots (`%USERPROFILE%\.claude`, `%USERPROFILE%\.agents`, a redirected profile) may be links and are used as macOS uses a linked `~/.claude` (owner answer 2).
- Every direct Win32 call this plan adds passes a `\\?\`-prefixed absolute path (or the `\??\` NT form inside a reparse buffer).
- Tests never write into a real user profile. Task 3 gives every test a fake home and, on Windows, a data folder inside it (`SCENERY_TEST_HOME`, `SCENERY_TEST_DATA_DIR`, debug builds only); no task un-gates a test before the code it exercises is lifted. The one release-build run (Task 31) runs as `scntest`, an account that exists only on the build box for that run, whose profile is reset before and after.
- Resource budgets are a release gate: daemon idle under 50 MB and under 0.1% CPU, under 100 MB under load; shim under 8 MB. Task 31 measures a signed-in daemon in a real desktop session on the Defender-enabled build box (owner answer 9).
- No backwards-compatibility shims: no Windows users exist, so nothing reads an older Windows layout and no `state.db` migration is needed for Windows rows.
- Unix-only tests are gated with `#[cfg(unix)]` and a `// Windows: <reason> (<plan or design reason>).` comment, never deleted. When this plan ends, `grep -rn "(Files plan)" crates` prints nothing.
- Steps that need a person at a Windows desktop are only in Task 32. Steps that need the owner elsewhere (a pairing code from the dev portal, one revoke in the portal, approving an AWS deploy) are named in their task.
- Git: commit and push directly to `main`. Never commit on weekdays 9am to 5pm ET. No Claude co-author or session trailers. Before each runner commit: `cargo fmt --all` and `cargo clippy --workspace --locked -- -D warnings`.
- Windows checks run with `scripts/win-check.sh [check|clippy|test|run -- <cmd>]` against `scenery-wintest` (`./devbox.sh start|stop win` in `../scenery-backend`). One user of the box at a time; the box is stopped when idle. The box's SSH session is an elevated Administrator in session 0: it can make file symlinks a standard user cannot, so tests that need "no privilege" use the debug seams named below.
- Task tracking is the board (`WINDOWS P3` card, component `runner`). No TODO lists in code or docs.

## Review Focus

1. **A Windows path with the user in it reaches the backend.** `C:\Users\Alice Smith\...`, `c:/users/alice`, `\\?\C:\Users\alice`, `C:\Users\ALICES~1`, a profile redirected to `D:\Profiles\alice` or `\\fs01\home$\alice`, the pipe name with the SID, or the computer name in an error. Task 12, `windows_upload_bodies_never_carry_the_user`.
2. **Removing or revoking a skill deletes through a junction.** A skill folder holding a junction to the user's Documents is removed; Documents must be untouched. Task 20, `revoke_never_deletes_through_an_inner_junction`.
3. **The same skill hashes differently on Windows.** A Mac and a Windows machine registering one skill get two versions, or a Windows install reads as drifted forever. Task 21, `golden_tree_hashes_match` and `unpacked_skill_rehashes_to_the_registry_hash`.
4. **Scenery rewrites a file another program holds open and loses it.** A partial file, a lost access list, or a silent skip. Task 16, `replace_keeps_the_access_list_and_attributes` and `sharing_violation_is_retried_then_named`.
5. **A tool name loses the user's name, or a leak slips through as "free text".** `alice-notes` must reach the backend as `alice-notes`; `failed: C:\Users\alice\x` must not. Task 11, `tool_names_keep_the_account_name` and `leftover_name_in_free_text_is_cut_and_logged`.

## File map

| Area | Create | Modify |
|---|---|---|
| Spec | (none) | `docs/superpowers/specs/2026-12-06-windows-runner-design.md` |
| Home seam | `crates/scenery-core/src/home.rs`, `home_tests.rs`, `clippy.toml` | the 38 non-test files that call `dirs::home_dir()`, `crates/scenery-daemon/src/sync/revoke_sweep.rs` (`test_home`), the 54 test files that set `HOME` |
| Paths | `crates/scenery-core/src/path_key.rs`, `path_key_tests.rs` | `state.rs` (`open_read_only_immutable`, `open_read_only_no_new_files`), every writer and reader of a path-keyed table, `restore_journal.rs` (`JournalEntry::new`) |
| Names | `crates/scenery-core/src/win_names.rs`, `win_names_tests.rs` | `name_collision.rs` (`Collisions::add`), `safe_path.rs` (`validate_component`) |
| Masking | `crates/scenery-core/src/mask_context.rs`, `mask_context_tests.rs`, `upload_guard.rs`, `upload_guard_tests.rs` | `path_mask.rs`, `crash_redact.rs`, `crash.rs`, `registry.rs`, `audit.rs`, `scan.rs`, `crates/scenery-daemon/src/managed_paths/{mcp_args.rs, mcp_args_golden.json, mcp_discovery.rs, drift.rs, discoveries.rs, local_edits.rs}`, `sync/reconciler.rs` |
| Backend | (none) | `../scenery-backend/backend/app/services/{mcp_discovery_sanitizer.py, path_mask.py}`, `tests/fixtures/mcp_args_golden.json`, `tests/test_discovery_path_masking.py`, `tests/test_migration_0127_mask_user_paths.py` |
| Files | `crates/scenery-core/src/{reparse.rs, fs_retry.rs, links.rs, exec_bit.rs}` and their `_tests.rs`, `crates/scenery-core/tests/tree_hash_golden.rs`, `tests/fixtures/tree_hash/vectors.json` | `atomic_file.rs`, `installer.rs`, `safe_copy.rs`, `skill_tree.rs`, `pack.rs`, `safe_unpack.rs`, `bundle_dir.rs`, `restore_journal.rs`, `importer.rs`, `crates/scenery-daemon/src/managed_paths/{links.rs, tracked.rs, sync_use.rs, durable.rs, pusher.rs, skill_merge.rs, drift.rs}`, `sync/reconciler.rs`, `crates/scenery-cli/src/sync_choose.rs`, every product rename, tree removal and canonicalize site |
| Gates | (none) | `platform.rs`, the 13 daemon and MCP gate sites, `crates/scenery-cli/src/{main.rs, local.rs, market.rs, uninstall.rs}`, `crates/scenery-cli/tests/{windows_not_ready.rs, windows_daemon.rs}` |
| Box | `scripts/win-session.sh`, `scripts/test_win_session.sh` | `../scenery-backend/infra/windows-testbox.yaml`, `CLAUDE.md` |

## Parallel groups

- **First:** Task 1 (docs), then Task 2 (it closes a live hole on main).
- **Group A (together, after 1):** Tasks 3, 5, 7, 13. Disjoint files except one `pub mod` line each in `crates/scenery-core/src/lib.rs`; Task 29 (backend repo infra) may run any time.
- **Then:** 4 (needs 3); 6 (needs 5); 8 (needs 4, 5); 9 (needs 5); 10 (needs 9, backend repo); 11 (needs 8); 12 (needs 10 on dev, 11).
- **Files chain:** 14 (needs 3, 13); 15 (needs 14); 16 (needs 14); 17 (needs 5, 13, 15); 18 (needs 17); 19 (needs 17); 20 (needs 19); 21 (needs 6, 15, 19); 22 and 23 (need 18; may run together).
- **Gates, in order:** 24 (needs 6, 7, 12, 16, 20, 21, 22, 23), 25, 26, 27, 28.
- **Box and owner:** 30 (needs 29), 31 (needs 28, 30), 32 (needs 31).

---

### Task 1: Spec amendments from the owner's answers

**Files:**
- Modify: `docs/superpowers/specs/2026-12-06-windows-runner-design.md`

**Interfaces:**
- Produces: the binding spec text every later task cites. No code.

- [ ] **Step 1: Amend the spec.** Make exactly these edits, each ending with "(owner, 2026-12-26)":
  - **Non-goals**, first bullet, append: "On Windows `scenery local`, `scenery market`, `scenery sync choose`, `scenery sync compare`, `scenery sync attention` and the runnerless `scenery scan` answer "not offered on Windows" for good; the tray icon and the portal are the Windows surfaces."
  - **Section 6**, after the Copy-mode bullet, add three bullets: "The newest-three pruning applies on macOS and Linux too: it is the one intended Unix change of the Windows work besides the case rule below." / "Folders above the skills roots (the profile, `.claude`, `.agents`) may be junctions, symlinks or redirected folders; Scenery works through them as macOS works through a linked `~/.claude`. The no-follow rule applies inside skill trees and to the link at `~/.claude/skills/<slug>` itself." / "A removal that meets a non-link reparse point (an online-only OneDrive file, a deduplicated file) moves the whole tool folder into Scenery's backups instead of deleting anything."
  - **Section 7, Names**, add: "A catalog skill whose folder name matches a folder of the user's own except for capital letters is not installed, on every platform: the user's folder wins, nothing is written, and the install is reported failed with a message naming the folder."
  - **Section 7, Path masking**, add three bullets: "The Windows account name and profile folder name are replaced only inside file paths and free-text error fields (error messages, crash text), never inside tool names, slugs or keys." / "The computer name is the device label in the portal, sent at registration as on macOS; everywhere else it is masked as `<host>`." / "Last step before an upload leaves a Windows machine, any string that still names the home, the account, a SID or the computer name is replaced by a fixed text and the rest is sent; the device logs the field, never the value."
  - **Section 12**, first bullet, append: "It goes to prod as soon as it passes on dev, independent of any runner release."
  - **Section 13**, E2E box bullet, append: "The automatic logon is a local standard user `scntest` whose password is generated on the box at setup and kept only as the LSA `DefaultPassword` secret, never in the template, user data, the registry or git. Checks reach that user's session through a scheduled task. The Windows resource budgets are measured there, signed in to dev."
  - **Decisions**, add a line: "**Plan 3 answers (2026-12-26):** all ten recommendations accepted; the amendments are marked (owner, 2026-12-26)."
- [ ] **Step 2: Check.** `grep -c "owner, 2026-12-26" docs/superpowers/specs/2026-12-06-windows-runner-design.md` prints `11` or more; `git diff` of the spec adds no em dash (U+2014).
- [ ] **Step 3: Commit.** `docs: Windows design amendments from the plan 3 owner answers`

---

### Task 2: Hold the folder-writing authoring commands on Windows now

`skill import <path>` has no gate on main: `importer::scaffold` writes `<parent of the skill folder>/<id>`, so `skill import %USERPROFILE%\.claude\skills\x\SKILL.md` writes into a client folder through a raw `canonicalize` and the fallback `BundleDir`. `skill init`, `skill convert` and `plugin import` write wherever `--output-dir` points. They are held until Task 26 lifts them, once Tasks 18 and 20 make their file work Windows-correct.

**Files:**
- Modify: `crates/scenery-cli/src/main.rs` (`cmd_skill_import` `:2667`, `cmd_skill_init` `:3018`, the `SkillCommand::Convert` arm `:1103`, the `PluginCommand::Import` arm `:1251`)
- Test: `crates/scenery-cli/tests/windows_not_ready.rs`

**Interfaces:**
- Produces: each of the four commands calls the existing `main.rs:981` wrapper `require_client_files_ready("<command>")` before anything is read or written. Unix unchanged.

- [ ] **Step 1: Write the failing test.**

```rust
#[test]
fn authoring_commands_that_write_folders_refuse() {
    assert_refused(&[
        &["skill", "import", "SKILL.md"],
        &["skill", "init", "demo", "--output-dir", "out"],
        &["skill", "convert", "x", "--output-dir", "out"],
        &["plugin", "import", "x", "--output-dir", "out"],
    ]);
}
```

- [ ] **Step 2: Run to verify it fails.** `scripts/win-check.sh run -- cargo test -p scenery-cli --test windows_not_ready authoring_commands -- --test-threads=1`. Expected: FAIL (exit 0 or a file error, not the not-ready message).
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to verify it passes.** Same command, then `scripts/win-check.sh run -- cargo test -p scenery-cli --test windows_not_ready -- --test-threads=1`. Expected: PASS. macOS: `cargo test -p scenery-cli` unchanged.
- [ ] **Step 5: Commit.** `windows: hold skill import, init, convert and plugin import until files work`

---

### Task 3: One home folder, with a test seam that also moves the data folder

**Files:**
- Create: `crates/scenery-core/src/home.rs`, `crates/scenery-core/src/home_tests.rs`
- Modify: `crates/scenery-core/src/lib.rs`; `crates/scenery-daemon/src/sync/revoke_sweep.rs` (delete the `test_home` module at `:359` and its uses), `crates/scenery-daemon/src/sync/revoke_sweep_windows_tests.rs` (`TempHome` uses `HomeOverride`)
- Modify (tests only): the 54 files that call `std::env::set_var("HOME", ..)` (for example `managed_paths/local/tests.rs:30`, `discoveries.rs:2025`, `mcp_discovery.rs:1652`, `:1693`, `:2228`, `idle_cost_bench.rs:258`/`:269`, `scenery-cli/src/uninstall.rs:2324`) set the home through `HomeOverride`; nothing is un-gated

**Interfaces:**
- Produces:

```rust
pub const TEST_HOME_ENV: &str = "SCENERY_TEST_HOME";
/// Debug builds: SCENERY_TEST_HOME when set, non-empty and absolute.
/// Otherwise dirs::home_dir() (Unix: $HOME; Windows: the profile folder).
/// Release builds compile the read out.
pub fn home_dir() -> Option<std::path::PathBuf>;
/// Test helper (debug builds). Sets HOME and SCENERY_TEST_HOME to `path`; on Windows
/// also sets SCENERY_TEST_DATA_DIR to `<path>\AppData\Local\Scenery` (created if missing,
/// so AppState and the pipe name follow the fake home). Restores all three on drop.
/// The caller holds its crate's environment lock, as today.
#[doc(hidden)]
pub struct HomeOverride { /* previous values */ }
impl HomeOverride { pub fn set(path: &std::path::Path) -> Self; }
```

- Consumes: Plan 2's `SCENERY_TEST_DATA_DIR` (`scenery_ipc::test_data_dir_override`).

Plan's calls: (1) on Unix `HomeOverride` sets only `HOME` and `SCENERY_TEST_HOME`, so a fake HOME moves the data folder exactly as today (`dirs::data_dir` follows HOME). (2) Integration tests pass `SCENERY_TEST_HOME` to the child they start; it works because tests run debug builds. (3) `install/mod.rs:317`/`:368` (`home_is_overridden`, a Unix passwd comparison) and `main.rs:896` (macOS pkg `PATH` fix) keep reading `HOME`: both are Unix logic about the variable itself.

- [ ] **Step 1: Write the failing tests** in `home_tests.rs`:

```rust
#[test] fn test_home_overrides_the_profile_folder() {
    let t = tempdir(); let _g = HomeOverride::set(t.path());
    assert_eq!(home_dir().unwrap(), t.path());
}
#[test] fn relative_override_is_ignored() {
    let _g = EnvGuard::set(TEST_HOME_ENV, "relative/dir");
    assert_eq!(home_dir(), dirs::home_dir());
}
#[cfg(windows)] #[test] fn override_moves_the_data_folder_into_the_fake_home() {
    let t = tempdir(); let _g = HomeOverride::set(t.path());
    assert_eq!(AppState::resolve_root_dir().unwrap().as_std_path(),
               t.path().join("AppData").join("Local").join("Scenery"));
}
#[cfg(unix)] #[test] fn unix_override_leaves_the_data_folder_rule_alone() {
    let t = tempdir(); let _g = HomeOverride::set(t.path());
    assert!(std::env::var_os("SCENERY_TEST_DATA_DIR").is_none());
}
#[test] fn drop_restores_every_variable() { /* values of HOME, SCENERY_TEST_HOME, SCENERY_TEST_DATA_DIR equal before and after */ }
```

- [ ] **Step 2: Run to verify they fail.** `cargo test -p scenery-core --lib home::` on macOS. Expected: FAIL to compile (`home` not found).
- [ ] **Step 3: Implement** `home.rs`; replace `revoke_sweep::test_home` with `HomeOverride` (the sweep reads `home::home_dir()`); convert each test `set_var("HOME", ..)` to `HomeOverride`.
- [ ] **Step 4: Run to verify they pass.** macOS: `cargo test --workspace -- --test-threads=1` (same pass count as before). Box: `scripts/win-check.sh run -- cargo test -p scenery-core --lib home -- --test-threads=1`, then `scripts/win-check.sh run -- cargo test -p scenery-daemon --lib revoke_sweep -- --test-threads=1`. Expected: PASS; `grep -rn 'set_var("HOME"' crates --include='*.rs' | grep -v scenery-core/src/home.rs` prints nothing; `grep -rn "mod test_home" crates` prints nothing.
- [ ] **Step 5: Commit.** `windows: one home folder with a debug-only test seam that moves the data folder too`

---

### Task 4: Every product home lookup through `home::home_dir`

**Files:**
- Create: `clippy.toml` (workspace root)
- Modify: the 38 non-test files that call `dirs::home_dir()`, including `crates/scenery-mcp/src/setup.rs` (`home_dir`, `:1275`), `crates/scenery-cli/src/uninstall.rs` (`dirs_home`, `:2275`), `crates/scenery-core/src/path_mask.rs`, `crash.rs`, `crates/scenery-daemon/src/managed_paths/mcp_discovery.rs`, `lib.rs` (the wire loop's `dirs::home_dir`)

**Interfaces:**
- Produces: `clippy.toml`:

```toml
disallowed-methods = [
  { path = "dirs::home_dir", reason = "use scenery_core::home::home_dir (test seam)" },
]
```

  `home.rs` carries `#[allow(clippy::disallowed_methods)]` on its one call. CI runs clippy without `--tests`, so test code is not linted.
- Produces: `setup.rs`'s `home_dir` and `uninstall.rs`'s `dirs_home` become calls to `scenery_core::home::home_dir()` (they read only `HOME` today, which is unset on Windows; design section 8). Plan 4 is told in "Order against the other plans".

- [ ] **Step 1: Write the failing check.** Add the `clippy.toml` entry. `cargo clippy --workspace --locked -- -D warnings` on macOS. Expected: FAIL, listing the 38 files.
- [ ] **Step 2: Implement.** Replace each call. No behaviour change on Unix (`home_dir` is `dirs::home_dir` without the variable).
- [ ] **Step 3: Run to verify.** `cargo clippy --workspace --locked -- -D warnings` and `cargo test --workspace -- --test-threads=1` on macOS; `scripts/win-check.sh clippy`; `scripts/win-check.sh test`. Expected: PASS, same pass counts as before.
- [ ] **Step 4: Commit.** `runner: every home lookup goes through scenery_core::home`

---

### Task 5: One stored form for paths, and the read-only SQLite URI on drive letters

**Files:**
- Create: `crates/scenery-core/src/path_key.rs`, `crates/scenery-core/src/path_key_tests.rs`
- Modify: `crates/scenery-core/src/lib.rs`, `crates/scenery-core/src/state.rs` (`open_read_only_immutable` `:1152`, `open_read_only_no_new_files` `:1190`)

**Interfaces:**
- Produces:

```rust
/// Unix: unchanged. Windows: `\\?\X:\` -> `X:\`, `\\?\UNC\s\sh\` -> `\\s\sh\`, `/` -> `\`,
/// drive letter upper-case, `.` components dropped, no trailing separator except a root.
/// Pure: no I/O, never resolves links, never changes the case of anything but the drive letter.
pub fn normalize(p: &std::path::Path) -> std::path::PathBuf;
/// `normalize(p)` as the text stored in state.db and journal entries (to_string_lossy).
pub fn stored(p: &std::path::Path) -> String;
/// `fs::canonicalize` then `normalize` (Unix: exactly `fs::canonicalize`).
pub fn canonical(p: &std::path::Path) -> std::io::Result<std::path::PathBuf>;
/// Same place: `normalize` both, then equal (Windows: case-insensitive, `char::to_lowercase`).
pub fn same_place(a: &std::path::Path, b: &std::path::Path) -> bool;
/// `a` is `base` or under it, by whole components, after `normalize` (Windows: case-insensitive).
pub fn starts_with(a: &std::path::Path, base: &std::path::Path) -> bool;
/// `/`-joined relative path (hashes, tar members, uploads).
pub fn rel_slash(rel: &std::path::Path) -> String;
/// `Some(on-disk name)` when `dir/name` resolves to an entry whose name on disk differs
/// from `name` only by case (a case-insensitive file system); `None` otherwise. Reads only.
pub fn case_variant(dir: &std::path::Path, name: &str) -> std::io::Result<Option<String>>;
```

- Produces: both read-only openers build `file:///C:/x/state.db?...` on Windows (prefix stripped, `\` to `/`, a `/` before the drive, `:` not percent-encoded). Unix output unchanged.

Plan's call: case folding uses `char::to_lowercase`; NTFS compares with its own upper-case table and a folder can be made case-sensitive (WSL flag). Both differences are accepted: Scenery builds its paths from the home and from directory listings, so the case it compares is the case on disk.

- [ ] **Step 1: Write the failing tests.**

```rust
#[cfg(windows)] #[test] fn normalize_strips_verbatim_and_fixes_drive_case() {
    assert_eq!(normalize(Path::new(r"\\?\c:\Users\a\x\")), PathBuf::from(r"C:\Users\a\x"));
    assert_eq!(normalize(Path::new(r"\\?\UNC\srv\sh\d")), PathBuf::from(r"\\srv\sh\d"));
    assert_eq!(normalize(Path::new("c:/Users/a/./x")), PathBuf::from(r"C:\Users\a\x"));
    assert_eq!(normalize(Path::new(r"C:\")), PathBuf::from(r"C:\"));
    assert_eq!(normalize(Path::new(r"C:\Users\MixedCase")), PathBuf::from(r"C:\Users\MixedCase"));
}
#[cfg(windows)] #[test] fn same_place_ignores_case_and_prefix() {
    assert!(same_place(Path::new(r"\\?\C:\Users\A\Skills\X"), Path::new(r"c:\users\a\skills\x")));
    assert!(!same_place(Path::new(r"C:\a\x"), Path::new(r"C:\a\x2")));
}
#[cfg(unix)] #[test] fn normalize_is_identity_on_unix() {
    for p in ["/Users/a/x/", "/a/./b", "rel/x"] { assert_eq!(normalize(Path::new(p)), PathBuf::from(p)); }
}
#[test] fn rel_slash_uses_forward_slashes() {
    assert_eq!(rel_slash(&Path::new("scripts").join("run.sh")), "scripts/run.sh");
}
#[test] fn starts_with_is_by_component() {
    assert!(!starts_with(Path::new("/h/alice2/x"), Path::new("/h/alice")));
    assert!(starts_with(Path::new("/h/alice/x"), Path::new("/h/alice")));
}
#[test] fn case_variant_reports_only_a_case_only_match() {
    // dir with "MySkill": case_variant(dir, "MySkill") == None; case_variant(dir, "other") == None;
    // case_variant(dir, "myskill") == Some("MySkill") when dir/myskill exists (case-insensitive FS),
    // else None (Linux). The test reads the FS rule from dir/myskill.exists(), never from cfg.
}
// state.rs tests
#[cfg(windows)] #[test] fn read_only_opens_work_on_a_drive_letter_path() {
    let t = tempdir(); let db = t.path().join("state.db");
    rusqlite::Connection::open(&db).unwrap().execute_batch("create table t(x)").unwrap();
    for c in [open_read_only_immutable(&db).unwrap(), open_read_only_no_new_files(&db).unwrap()] {
        assert_eq!(c.query_row("select count(*) from t", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    }
    assert!(!t.path().join("state.db-wal").exists());
}
```

- [ ] **Step 2: Run to verify they fail.** `cargo test -p scenery-core --lib path_key` on macOS; `scripts/win-check.sh run -- cargo test -p scenery-core --lib -- path_key read_only_opens --test-threads=1`. Expected: FAIL to compile; then `read_only_opens_work_on_a_drive_letter_path` fails ("unable to open database file").
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to verify they pass.** Same commands; `cargo test -p scenery-cli --test scan_footprint --test status_footprint` on macOS. Expected: PASS, footprint tests unchanged.
- [ ] **Step 5: Commit.** `windows: one stored form for paths; read-only SQLite opens on drive letters`

---

### Task 6: Path-keyed state uses the stored form

**Files:**
- Modify: every SQL statement that binds a path for these columns: `managed_path_markers.path`, `skill_link_copies.path`, `adopt_pending_takeovers.source_path`, `tracked_skills.path`, `tracked_neutralizations.tracked_path` and `entry_path`, `auto_manage_attempts.source_path` (schemas in `crates/scenery-core/src/state.rs:1397-1485`), `quarantine_provenance.copy_path` and `original_path` (`crates/scenery-daemon/src/managed_paths/put_back.rs:88`); the comparisons in `managed_paths/marker.rs` (`tracked_marker_for_path` `:506`, `db_owns_path` `:682`, `proves_own_dir` `:706`); `crates/scenery-core/src/restore_journal.rs` (`JournalEntry::new` stores `path_key::stored(target_path)`)
- Test: `crates/scenery-daemon/src/managed_paths/marker_tests.rs`, `put_back_tests.rs`, `crates/scenery-core/src/restore_journal.rs` tests

**Interfaces:**
- Consumes: `path_key::stored` (Task 5).
- Produces: the rule, written as the module doc of `path_key`: a path bound into one of the columns above, or written as a journal `target_path`, is `path_key::stored(p)`; a path read back is used as stored. `skill_local_names` holds slugs, not paths, and is not touched. Unix: `stored` is the identity, so no Unix row changes and no migration runs.

- [ ] **Step 1: Write the failing tests** (Windows):

```rust
#[cfg(windows)] #[test] fn a_marker_written_verbatim_is_found_by_the_plain_spelling() {
    // HomeOverride; insert a marker for r"\\?\C:\...\.agents\skills\x" through the marker writer;
    // tracked_marker_for_path(conn, r"c:\...\.agents\skills\x") is Some; db_owns_path(conn, "skill", same) is true
}
#[cfg(windows)] #[test] fn quarantine_provenance_is_keyed_by_the_stored_form() {
    // record provenance for a copy path spelled with '/' separators; put-back lookup with '\' finds it
}
#[cfg(windows)] #[test] fn journal_target_paths_are_stored_normalised() {
    // JournalEntry::new(op, source, r"\\?\c:\x\y").target_path == r"C:\x\y"
}
```

- [ ] **Step 2: Run to verify they fail.** `scripts/win-check.sh run -- cargo test -p scenery-core -p scenery-daemon --lib -- verbatim stored_form stored_normalised --test-threads=1`. Expected: FAIL (lookups miss).
- [ ] **Step 3: Implement.** List every changed statement in the task report.
- [ ] **Step 4: Run to verify they pass.** Same command; macOS `cargo test -p scenery-core -p scenery-daemon --lib -- --test-threads=1`. Expected: PASS, Unix counts unchanged.
- [ ] **Step 5: Commit.** `windows: path-keyed state and journal entries use one stored form`

---

### Task 7: Names Windows cannot hold

**Files:**
- Create: `crates/scenery-core/src/win_names.rs`, `crates/scenery-core/src/win_names_tests.rs`
- Modify: `crates/scenery-core/src/lib.rs`, `name_collision.rs` (`Collisions::add` `:40`), `safe_path.rs` (`validate_component` `:32`)

**Interfaces:**
- Produces:

```rust
#[derive(Debug, PartialEq, Eq)]
pub enum WinNameError { Reserved, BadChar(char), TrailingDotOrSpace, Control }
/// Pure, compiled everywhere. Reserved: CON PRN AUX NUL COM1-9 LPT1-9 COM¹ COM² COM³ LPT¹ LPT² LPT³,
/// alone or before any extension, any case. Bad: < > : " / \ | ? *. Control: 0-31. Trailing `.` or space.
pub fn check_component(name: &str) -> Result<(), WinNameError>;
```

- Produces (Windows only): `Collisions::add` checks each component before the fold check and fails with "this skill has a file name Windows cannot use: <relative path>" (a relative `/` path, which names no user); `validate_component` refuses such a name too. Every caller runs `Collisions` before writing, so the install fails whole with nothing written. Task 24 proves the portal sees the error.

- [ ] **Step 1: Write the failing tests.**

```rust
#[test] fn reserved_names_in_any_case_and_with_extensions() {
    for n in ["CON", "con.md", "Aux.txt", "nul", "COM1", "lpt9.log", "COM¹"] { assert_eq!(check_component(n), Err(WinNameError::Reserved), "{n}"); }
    for n in ["CONSOLE.md", "com10", "auxiliary", "SKILL.md"] { assert!(check_component(n).is_ok(), "{n}"); }
}
#[test] fn bad_characters_and_trailing_dot_or_space() {
    assert_eq!(check_component("a:b"), Err(WinNameError::BadChar(':')));
    assert_eq!(check_component("notes."), Err(WinNameError::TrailingDotOrSpace));
    assert_eq!(check_component("notes "), Err(WinNameError::TrailingDotOrSpace));
    assert_eq!(check_component("a\u{1}b"), Err(WinNameError::Control));
}
#[cfg(windows)] #[test] fn a_bundle_with_a_reserved_name_installs_nothing() {
    // unpack_cskill_archive of a tar.gz holding SKILL.md and docs/aux.md: Err whose text contains "docs/aux.md"; dest has no entries
}
#[cfg(unix)] #[test] fn unix_still_accepts_windows_reserved_names() {
    assert!(Collisions::new().add(&["docs", "aux.md"]).is_ok());
}
```

- [ ] **Step 2: Run to verify they fail.** `cargo test -p scenery-core --lib win_names` on macOS; `scripts/win-check.sh run -- cargo test -p scenery-core --lib -- win_names a_bundle_with_a_reserved_name --test-threads=1`. Expected: FAIL to compile.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to verify they pass.** Same commands. Expected: PASS.
- [ ] **Step 5: Commit.** `windows: a skill with a file name Windows cannot hold fails whole, before any write`

---

### Task 8: The mask context and Windows masking in the core

**Files:**
- Create: `crates/scenery-core/src/mask_context.rs`, `crates/scenery-core/src/mask_context_tests.rs`
- Modify: `crates/scenery-core/src/lib.rs`, `Cargo.toml` (features `Win32_System_SystemInformation`, `Win32_System_WindowsProgramming`), `path_mask.rs` (`mask_user_paths`, `mask_user_paths_in`, `mask_json`, `mask_json_in`), `path_mask_tests.rs`, `crash_redact.rs` (`collapse_user_paths` `:87`, `redact` `:186`), `crash_redact_tests.rs`, `crash.rs` (`clean` `:109`, `home_dir_string` `:99`, `user_name_string` `:103`), `home.rs` (`HomeOverride::set` and its drop call `MaskContext::reset`)

**Interfaces:**
- Consumes: `home::home_dir` (Task 3), `path_key::normalize` and `starts_with` (Task 5).
- Produces:

```rust
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MaskContext {
    /// The home in stored form; on Windows also its 8.3 short form (GetShortPathNameW), when different.
    pub homes: Vec<String>,
    /// Windows: GetUserNameW and the profile folder's last component. Unix: crash.rs's user name, as today.
    pub user_names: Vec<String>,
    /// Windows: GetComputerNameExW, NetBIOS and DNS host names. Unix: empty.
    pub host_names: Vec<String>,
}
impl MaskContext {
    /// Built on first use and cached behind a RwLock; rebuilt after reset().
    pub fn current() -> std::sync::Arc<MaskContext>;
    /// Drops the cache (HomeOverride calls it on set and on drop).
    pub fn reset();
    /// A one-home context (what mask_user_paths_in builds).
    pub fn for_home(home: &std::path::Path) -> MaskContext;
    /// Debug builds: current() returns `ctx` until the guard drops.
    #[doc(hidden)] pub fn set_for_test(ctx: MaskContext) -> MaskTestGuard;
}
// path_mask
/// Paths only, in any string: each home in `ctx.homes` in any Windows spelling (case-insensitive,
/// `\` or `/`, optional `\\?\`, `\??\` or `\\?\UNC\` prefix) becomes `~` and the rest of that path is
/// written with `/`; `X:\Users\<name>` or `X:/Users/<name>` (any drive and case; the name runs to the
/// next separator, quote or line end, so spaces are inside it) becomes `~`, except the system folders
/// Public, Default, Default User and All Users (written `C:/Users/Public/...`); `S-1-5-21-<n>-<n>-<n>[-<n>]`
/// becomes `<sid>`. Never touches a word that is not inside a path.
pub fn mask_paths_with(text: &str, ctx: &MaskContext) -> String;
/// mask_paths_with, then (Windows) each ctx.user_names entry of 3+ characters as a whole word,
/// case-insensitive, becomes `~`, and each ctx.host_names entry becomes `<host>`.
pub fn mask_free_text_with(text: &str, ctx: &MaskContext) -> String;
/// mask_paths_with on every string; mask_free_text_with on strings under upload_guard::FREE_TEXT_KEYS.
pub fn mask_json_with(value: &mut serde_json::Value, ctx: &MaskContext);
// crash_redact (new signature)
pub fn redact(text: &str, ctx: &MaskContext) -> String;
```

- Produces: `mask_user_paths(text)` is `mask_paths_with(text, &MaskContext::current())`, `mask_json(v)` is `mask_json_with(v, &MaskContext::current())`; `mask_user_paths_in(text, home)` and `mask_json_in` build `MaskContext::for_home`. `crash.rs::clean` calls `redact(text, &MaskContext::current())`; `home_dir_string` and `user_name_string` feed `MaskContext::current()` on Unix only and are otherwise deleted. The free-text key list lives in `upload_guard` (Task 11); this task adds it as `pub const FREE_TEXT_KEYS: &[&str] = &["error", "error_message", "message", "detail", "reason", "text", "summary"];` in a new `upload_guard.rs` holding only that constant.
- Produces (Unix): every output is byte-identical to today's. `redact` keeps today's rules exactly (home replaced, `collapse_user_paths`, the user name of 4+ characters other than `root` replaced as a substring, then the secret masking).

Plan's calls: (1) masked paths go up with `/` (`~/.claude/skills/x`), design section 7. (2) The account and computer names are masked as whole words only in free text (owner answer 7, answer 1); inside a path the Users rule and the home already cover them. (3) Names shorter than 3 characters are not masked as words: they would erase ordinary text. (4) `current()` is a cache behind a `RwLock`, not a `OnceLock`, so tests and a changed home see the new value.

- [ ] **Step 1: Write the failing tests.** Pure tests run on every platform with an explicit context; "Windows" means the input form, not the test host.

```rust
fn win_ctx() -> MaskContext { MaskContext {
    homes: vec![r"C:\Users\Alice Smith".into(), r"C:\Users\ALICES~1".into()],
    user_names: vec!["alice".into(), "Alice Smith".into()], host_names: vec!["DESKTOP-7Q2".into()] } }
#[test] fn windows_home_with_a_space_is_masked_whole() {
    assert_eq!(mask_paths_with(r"open C:\Users\Alice Smith\.claude\skills\x failed", &win_ctx()),
               "open ~/.claude/skills/x failed");
}
#[test] fn windows_home_in_any_case_and_prefix() {
    for s in [r"c:\users\alice smith\x", r"\\?\C:\Users\Alice Smith\x", "C:/Users/Alice Smith/x", r"C:\Users\ALICES~1\x"] {
        assert_eq!(mask_paths_with(s, &win_ctx()), "~/x", "{s}");
    }
}
#[test] fn other_drive_users_folder_is_masked() {
    assert_eq!(mask_paths_with(r"D:\Users\bob\proj", &MaskContext::default()), "~/proj");
}
#[test] fn redirected_profile_is_masked_through_the_context() {
    let ctx = MaskContext { homes: vec![r"\\fs01\home$\alice".into(), r"D:\Profiles\alice".into()], ..Default::default() };
    assert_eq!(mask_paths_with(r"\\fs01\HOME$\alice\a and D:\profiles\Alice\b", &ctx), "~/a and ~/b");
}
#[test] fn sid_is_masked_in_paths_and_text() {
    assert_eq!(mask_paths_with(r"\\.\pipe\scenery-agent-S-1-5-21-111-222-333-1001", &win_ctx()),
               r"\\.\pipe\scenery-agent-<sid>");
}
#[test] fn names_are_masked_only_in_free_text() {
    assert_eq!(mask_paths_with("alice-notes on DESKTOP-7Q2", &win_ctx()), "alice-notes on DESKTOP-7Q2");
    assert_eq!(mask_free_text_with("failed for alice on DESKTOP-7Q2", &win_ctx()), "failed for ~ on <host>");
    assert_eq!(mask_free_text_with("alice-notes", &win_ctx()), "alice-notes"); // '-' joins the word
}
#[test] fn json_masks_names_only_under_free_text_keys() {
    let mut v = json!({"name": "alice-notes", "path": r"C:\Users\alice\x", "error": "alice: denied"});
    mask_json_with(&mut v, &win_ctx());
    assert_eq!(v, json!({"name": "alice-notes", "path": "~/x", "error": "~: denied"}));
}
#[test] fn public_users_folder_is_kept() {
    assert_eq!(mask_paths_with(r"C:\Users\Public\x", &MaskContext::default()), "C:/Users/Public/x");
}
#[test] fn unix_output_is_unchanged() {
    let ctx = MaskContext::for_home(Path::new("/Users/adam"));
    for i in ["/Users/adam/x y", "/home/bob/x", "/Users/Shared/x", "no path here"] {
        assert_eq!(mask_paths_with(i, &ctx), mask_user_paths_in(i, Some(Path::new("/Users/adam"))));
    }
}
// crash_redact_tests.rs
#[test] fn unix_redact_is_byte_identical_to_the_old_rules() {
    // a checked-in table (crash_redact_vectors.json, generated on macOS from today's redact(text, home, user)
    // before this task's change) of 12 texts with home, user, secrets and URLs; for each,
    // redact(text, &MaskContext{homes:[home], user_names:[user], ..}) equals the recorded output
}
#[test] fn windows_crash_text_is_masked() {
    assert_eq!(redact(r"panic at C:\Users\Alice Smith\x.rs on DESKTOP-7Q2", &win_ctx()), "panic at ~/x.rs on <host>");
}
// mask_context_tests.rs
#[cfg(windows)] #[test] fn current_names_the_account_the_profile_and_the_computer() {
    // user_names contains GetUserNameW's value; host_names contains %COMPUTERNAME%; homes[0] == stored(home_dir())
}
#[test] fn home_override_resets_the_cache() {
    let a = tempdir(); let _g = HomeOverride::set(a.path());
    assert_eq!(MaskContext::current().homes[0], path_key::stored(a.path()));
}
```

  (The Unix vectors file is generated by a one-off test run before the change and checked in; if a recorded output looks wrong, the vectors stay as recorded: they pin today's behaviour, not an ideal.)
- [ ] **Step 2: Run to verify they fail.** `cargo test -p scenery-core --lib -- path_mask mask_context crash_redact` on macOS. Expected: FAIL (new functions missing).
- [ ] **Step 3: Implement.** Existing `/`-path rules in `collapse_user_paths` stay byte-for-byte; the Windows rules apply only to a match preceded by `X:` or written with `\`.
- [ ] **Step 4: Run to verify they pass.** Same command; `scripts/win-check.sh run -- cargo test -p scenery-core --lib -- path_mask mask_context crash_redact --test-threads=1`. Expected: PASS on both.
- [ ] **Step 5: Commit.** `windows: mask Windows homes, SIDs, and the account and computer names in free text`

---

### Task 9: Windows paths in MCP arguments (runner golden file)

**Files:**
- Modify: `crates/scenery-daemon/src/managed_paths/mcp_args.rs` (`mask_path` `:169`, `normalize_path` `:140`, `SYSTEM_HOMES` `:122`), `mcp_args_golden.json`, `mcp_args_tests.rs`, `managed_paths/mcp_discovery.rs` (`mask_home_dir` `:533`)

**Interfaces:**
- Consumes: `path_key::starts_with` (Task 5).
- Produces (`mask_path`, golden-shared with the backend): an argument that starts with `X:\`, `X:/`, `\\?\X:\` or `\\` is a Windows path. It is normalised (prefix stripped, `/` separators, drive upper-case, `.` and `..` resolved lexically); `X:/Users/<u>/rest` with `<u>` not a system folder becomes `~/rest`; a UNC path becomes `<redacted>` unless it starts with the current home; anything else is returned in the normalised `/` form. `mask_home_dir` compares through `path_key::starts_with`. Unix paths unchanged.

Plan's call: a UNC path in MCP arguments is redacted whole, because its server name can be this computer's name.

- [ ] **Step 1: Write the failing tests.** Add to `mcp_args_golden.json` with `"added_by": "windows"`: `C:\Users\alice\mcp\server.js` -> `~/mcp/server.js`; `c:/users/Alice/x.js` -> `~/x.js`; `\\?\C:\Users\alice\x.js` -> `~/x.js`; `C:\Program Files\nodejs\node.exe` as the command -> basename `node.exe`; `C:\Users\Public\tools\t.js` -> `C:/Users/Public/tools/t.js`; `\\fs01\share\t.js` -> `<redacted>`; `D:\tools\..\Users\bob\t.js` -> `~/t.js`. In `mcp_discovery.rs` tests: `#[cfg(windows)] fn mask_home_dir_ignores_case_and_prefix()` (home `C:\Users\Alice`, value `c:\users\alice\x` gives `~/x`).
- [ ] **Step 2: Run to verify they fail.** `cargo test -p scenery-daemon --lib -- mcp_args mask_home_dir` on macOS. Expected: `golden_vectors_match_exactly` (`mcp_args_tests.rs:36`) FAILS on the new vectors.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to verify they pass.** Same command; `scripts/win-check.sh run -- cargo test -p scenery-daemon --lib -- mcp_args mask_home_dir --test-threads=1`. Expected: PASS on macOS and Windows (Linux through CI).
- [ ] **Step 5: Commit.** `windows: MCP argument masking handles Windows paths (shared golden file)`

---

### Task 10: Backend masking for Windows paths (scenery-backend repo)

**Files (in `../scenery-backend/backend`):**
- Modify: `app/services/mcp_discovery_sanitizer.py` (`_mask_home`, `_normalize_path`, `_SYSTEM_HOMES`), `app/services/path_mask.py` (`_MARKERS`, `mask_user_paths`), `tests/fixtures/mcp_args_golden.json` (copied byte for byte from the runner's after Task 9), `tests/test_discovery_path_masking.py`, `tests/test_migration_0127_mask_user_paths.py`

**Interfaces:**
- Consumes: Task 9's golden file.
- Produces: `_mask_home` follows the runner's Windows rule exactly (same vectors). `path_mask.mask_user_paths` matches `\Users\` and `:/Users/` in any case, and after a Windows-form match the name runs to the next separator, quote or line end. Migration 0127 is not changed (no Windows row was ever stored, since Windows uploads were held); its pin test is narrowed to the vectors both rules share.

- [ ] **Step 1: Write the failing tests.** Copy the golden file. In `test_discovery_path_masking.py`:

```python
@pytest.mark.parametrize("raw,masked", [
    (r"c:\users\alice\x", "~/x"),
    (r"C:\Users\Alice Smith\.claude\skills\x", "~/.claude/skills/x"),
    ("D:/USERS/bob/p", "~/p"),
    (r"C:\Users\Public\x", "C:/Users/Public/x"),
])
def test_safety_net_masks_windows_homes_in_any_case(raw, masked):
    assert mask_user_paths(raw) == masked
```

- [ ] **Step 2: Run to verify they fail.** `cd ../scenery-backend && make test PYTEST_ARGS="tests/test_mcp_discovery_sanitizer.py tests/test_discovery_path_masking.py tests/test_migration_0127_mask_user_paths.py -q"`. Expected: the `windows` golden vectors and the new test FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to verify they pass.** Same command, then `make test`. Expected: PASS.
- [ ] **Step 5: Commit and ship.** Commit `masking: Windows home paths in MCP args and the safety net`, push, then `./train.sh --yes-dev` (dev, then prod at its prompt as soon as dev's smoke checks pass, owner answer 10; then demo, which keeps the demo equal to prod). Expected: one green status line per environment. If this run started dev, accept its `devbox.sh stop` offer unless Task 12's box work follows at once.

---

### Task 11: The upload guard on every sender

**Files:**
- Modify: `crates/scenery-core/src/upload_guard.rs` (from Task 8), create `upload_guard_tests.rs`
- Modify (senders): `crates/scenery-core/src/registry.rs` (`upload_audit_batch` `:872`, `upload_crash_reports` `:916`, `compile_and_publish` `:1206`, `auto_manage` `:1288`, `register_skill` `:1357`, `upload_local_version` `:1378`, `report_branch_state` `:1410`, `submit_change_request` `:1556`, `preview_scan` `:1606`, `share_private_skill` `:1665`, `notify_own_skill_uninstalled` `:1719`, `deactivate_installation` `:1752`, `deactivate_mcp_installation` `:1779`, `deactivate_plugin_installation` `:1809`, `runner_import_preview` `:1879`, `runner_import_submit` `:1931`, `import_preview` `:1989`, `import_submit` `:2039`, `upload_skill_ratings` `:2089`, `upload_execution_stats` `:2136`), `crates/scenery-core/src/scan.rs` (`HttpScanClient` `:193`), `crates/scenery-daemon/src/sync/reconciler.rs` (`installation_status_body` `:2991`, which every skill, MCP and plugin status PATCH uses), `crates/scenery-daemon/src/managed_paths/local_edits.rs` (the branch PATCH `:817`), `drift.rs` (report body), `discoveries.rs` (report body)

**Interfaces:**
- Consumes: `MaskContext`, `mask_json_with`, `mask_free_text_with`, `mask_paths_with` (Task 8).
- Produces:

```rust
/// Replaces a string that still leaks after masking.
pub const CUT_TEXT: &str = "[removed by Scenery: it named this computer's user]";
#[derive(Debug, Default, PartialEq)]
pub struct Guarded { pub cut: Vec<String> /* JSON pointers of the values replaced */ }
/// Last step before a JSON body leaves the machine. Windows: mask_json_with(ctx), then every
/// string that still leaks is replaced by CUT_TEXT and one warn line per cut is logged with `what`
/// and the JSON pointer, never the value. Unix: returns Guarded::default() and leaves `body` untouched.
pub fn guard_json(what: &'static str, body: &mut serde_json::Value, ctx: &MaskContext) -> Guarded;
/// The same for one text form field: free text (names masked as words) or a path field.
pub fn guard_free_text(what: &'static str, text: &str, ctx: &MaskContext) -> String;
pub fn guard_path_text(what: &'static str, text: &str, ctx: &MaskContext) -> String;
/// A string leaks when it contains (case-insensitive) a home of ctx in any spelling, an
/// `X:\Users\<name>` path whose name is not a system folder, or `S-1-5-21-\d+-\d+-\d+`;
/// a free-text string also leaks when it holds a ctx user or host name of 3+ characters as a whole word.
pub fn leaks(text: &str, ctx: &MaskContext, free_text: bool) -> bool;
```

- Produces: each sender listed under Files passes its body (or each text form field) through the guard with `MaskContext::current()` just before the request is built, at the same point as today's `require_path_masking_ready` call where there is one (the hold stays until Task 12). `installation_status_body` sends `guard_free_text` of the real error on Windows; `WINDOWS_INSTALL_ERROR_TEXT` stays until Task 12. Skill tarballs are the user's files and are not rewritten; their tar member names are relative paths.
- Produces: what is not guarded, and why, as the module doc: device registration (`scenery-daemon/src/lib.rs:2783`, `scenery-cli/src/main.rs:5205`) sends `hostname` as the device label (owner answer 1; `scan_identity::hostname` reads only `HOSTNAME` on Windows, so it is `unknown` there until Plan 4) and no path; sign-in and token requests carry no path; GETs carry no body; MCP tool calls forwarded to the gateway are the user's own request to that tool and are passed as they are.

Plan's call (owner answer 8): a leftover leak is cut, the rest of the body is sent, and the device logs which field was cut. Nothing is held forever, so no queue grows.

- [ ] **Step 1: Write the failing tests** (`upload_guard_tests.rs`; pure, explicit context, Windows rules exercised through `cfg(windows)` where the rule is Windows-only):

```rust
#[cfg(windows)] #[test] fn masked_body_passes_unchanged_after_masking() {
    let mut v = json!({"p": r"C:\Users\Alice Smith\x"}); let g = guard_json("t", &mut v, &win_ctx());
    assert_eq!(v, json!({"p": "~/x"})); assert!(g.cut.is_empty());
}
#[cfg(windows)] #[test] fn tool_names_keep_the_account_name() {
    let mut v = json!({"name": "alice-notes", "slug": "alice"}); let g = guard_json("t", &mut v, &win_ctx());
    assert_eq!(v, json!({"name": "alice-notes", "slug": "alice"})); assert!(g.cut.is_empty());
}
#[cfg(windows)] #[test] fn leftover_name_in_free_text_is_cut_and_logged() {
    // "error": "x-alice-y failed": masking keeps it (not a whole word), but `leaks` with free_text sees no
    // whole word either, so it passes; "error": "ALICE failed" is masked to "~ failed".
    // A home spelled in a way masking misses (r"C:\Users\Alice Smith" inside "C:\\Users\\Alice Smith\\x"
    // JSON-escaped twice) is cut: value == CUT_TEXT, g.cut == ["/error"], and the captured log line holds
    // "/error" and not "Alice".
}
#[cfg(unix)] #[test] fn unix_bodies_are_never_touched() {
    let mut v = json!({"p": "/Users/adam/x"}); let before = v.clone();
    assert_eq!(guard_json("t", &mut v, &MaskContext::for_home(Path::new("/Users/adam"))), Guarded::default());
    assert_eq!(v, before);
}
```

- [ ] **Step 2: Run to verify they fail.** `cargo test -p scenery-core --lib upload_guard` on macOS; `scripts/win-check.sh run -- cargo test -p scenery-core --lib upload_guard -- --test-threads=1`. Expected: FAIL to compile.
- [ ] **Step 3: Implement** the module, then each sender.
- [ ] **Step 4: Run to verify they pass.** Same commands; macOS `cargo test -p scenery-core -p scenery-daemon -- --test-threads=1` (every existing body assertion passes unchanged). Expected: PASS.
- [ ] **Step 5: Commit.** `windows: every upload is masked and guarded as its last step`

---

### Task 12: Release the held uploads

**Files:**
- Modify: `crates/scenery-core/src/platform.rs` (delete `require_path_masking_ready`; rename `is_path_masking_hold` to `is_platform_hold`), `registry.rs` (the seven calls at `:873`, `:917`, `:1212`, `:1289`, `:1361`, `:1382`, `:1612`; delete `path_uploads_are_held_on_windows` `:3692`; un-gate the tests from `:3212`), `audit.rs` (`:297`, three gated tests), `crash.rs` (upload re-masks), `crash_tests.rs` (delete `held_upload_keeps_records_pending_on_windows` `:116`), `crates/scenery-daemon/src/managed_paths/drift.rs:565`, `discoveries.rs:1196`, `sync/reconciler.rs` (delete `WINDOWS_INSTALL_ERROR_TEXT` `:2984` and its two test assertions `:5622`, `:5639`)

**Interfaces:**
- Consumes: Tasks 8 to 11; Task 10 live on dev and prod.
- Produces: no upload is held on Windows; each is masked and guarded. Queued crash records are redacted again at upload (`redact` is idempotent on its own output), because records queued under Plan 2 were redacted with the old rules. Audit rows queued in the buffer are masked by the batch's `guard_json`.

- [ ] **Step 1: Write the failing tests.**

```rust
// registry.rs tests (replaces path_uploads_are_held_on_windows)
#[cfg(windows)] #[test] fn windows_upload_bodies_never_carry_the_user() {
    // HomeOverride to <tmp>\Users\Alice Smith; MaskContext::set_for_test(home, user "alice", host "DESKTOP-7Q2");
    // mockito records the bodies of upload_audit_batch (payload with the home path and the pipe name
    // \\.\pipe\scenery-agent-S-1-5-21-1-2-3-1001), upload_crash_reports, compile_and_publish, auto_manage,
    // register_skill, upload_local_version, preview_scan (source_path under the home), report_branch_state,
    // share_private_skill, runner_import_preview (raw input "node C:\Users\Alice Smith\mcp\s.js"),
    // upload_skill_ratings, and installation_status_body("failed", Some(r"failed: C:\Users\Alice Smith\.agents\skills\x locked")).
    // For every body: no "alice" or "smith" (any case) outside the value "alice-notes" used as a skill name,
    // no "S-1-5-21", no "DESKTOP-7Q2"; "~/" present where a path was; the skill name "alice-notes" arrives unchanged.
}
// crash_tests.rs
#[cfg(windows)] #[test] fn queued_crash_record_is_masked_again_at_upload() {
    // write a queued record file whose text holds r"C:\Users\Alice Smith\x.rs" (as a Plan 2 build left it);
    // upload_crash_reports: the mockito body holds "~/x.rs" and no "Alice"; the record is deleted on 200
}
```

  Un-gate, unchanged, the 13 core tests gated "held until masking lands" and the helper they use: `audit.rs` `sqlite_buffer_flush_deletes_rows_on_success`, `sqlite_buffer_flush_error_chain_includes_http_status_and_body`, `sqlite_buffer_survives_daemon_restart`; `registry.rs` `compile_and_publish_sends_discovery_id_when_some`, `compile_and_publish_omits_discovery_id_when_none`, `auto_manage_sends_every_field_with_user_bearer_and_parses_the_response`, `auto_manage_maps_protocol_refusals_and_fails_on_server_errors`, `minimal_gz_bytes`, `register_sends_the_fields_with_the_user_bearer_and_parses_the_answer`, `authoring_refusals_carry_code_message_suggestions_and_files`, `preview_scan_parses_the_verdict_and_never_needs_a_catalog_name`; `crash_tests.rs` `upload_deletes_on_success`, `upload_drops_records_the_backend_rejects_as_invalid`. The 15 `scenery-mcp` authoring tests are Task 25's.
- [ ] **Step 2: Run to verify they fail.** `scripts/win-check.sh run -- cargo test -p scenery-core --lib -- windows_upload_bodies queued_crash_record sqlite_buffer compile_and_publish auto_manage register_sends authoring_refusals preview_scan upload_ --test-threads=1`. Expected: FAIL (uploads still held).
- [ ] **Step 3: Implement.** Then `grep -rn "require_path_masking_ready\|is_path_masking_hold\|WINDOWS_INSTALL_ERROR_TEXT" crates --include='*.rs'` prints nothing.
- [ ] **Step 4: Run to verify they pass.** Same command; `scripts/win-check.sh test`; macOS `cargo test -p scenery-core -p scenery-daemon -- --test-threads=1`. Expected: PASS; Unix bodies unchanged.
- [ ] **Step 5: Commit.** `windows: held uploads are released, masked and guarded`

---

### Task 13: What a path is, without following it

**Files:**
- Create: `crates/scenery-core/src/reparse.rs`, `crates/scenery-core/src/reparse_tests.rs`
- Modify: `crates/scenery-core/src/lib.rs`, `Cargo.toml` (features `Win32_Storage_FileSystem`, `Win32_System_IO`, `Win32_System_Ioctl` if missing)

**Interfaces:**
- Produces:

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkKind { Symlink, Junction }
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry { Missing, File, Dir, Link(LinkKind), OtherReparse { tag: u32 } }
/// From symlink_metadata; on Windows FILE_ATTRIBUTE_REPARSE_POINT and the tag read through a
/// handle opened with FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS. Never follows anything.
pub fn classify(p: &std::path::Path) -> std::io::Result<Entry>;
/// Pure rule, tested everywhere: IO_REPARSE_TAG_SYMLINK -> Link(Symlink), IO_REPARSE_TAG_MOUNT_POINT ->
/// Link(Junction), any other tag -> OtherReparse; no reparse attribute -> File or Dir.
pub fn classify_attrs(attributes: u32, tag: u32, is_dir: bool) -> Entry;
```

- [ ] **Step 1: Write the failing tests.**

```rust
#[test] fn attrs_rule() {
    assert_eq!(classify_attrs(0x400, 0xA000_000C, false), Entry::Link(LinkKind::Symlink));
    assert_eq!(classify_attrs(0x410, 0xA000_0003, true), Entry::Link(LinkKind::Junction));
    assert_eq!(classify_attrs(0x400, 0x9000_601A, false), Entry::OtherReparse { tag: 0x9000_601A }); // cloud
    assert_eq!(classify_attrs(0x10, 0, true), Entry::Dir);
}
#[test] fn missing_file_and_dir() { /* tempdir: Missing, File, Dir */ }
#[cfg(unix)] #[test] fn unix_symlink_is_a_link() { /* std symlink: Link(Symlink) */ }
#[cfg(windows)] #[test] fn junction_made_by_mklink_is_a_junction() {
    // cmd /c mklink /J t\j t\target: classify(j) == Link(Junction); target untouched
}
```

- [ ] **Step 2: Run to verify they fail.** `cargo test -p scenery-core --lib reparse` on macOS; `scripts/win-check.sh run -- cargo test -p scenery-core --lib reparse -- --test-threads=1`. Expected: FAIL to compile.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to verify they pass.** Same commands. Expected: PASS.
- [ ] **Step 5: Commit.** `windows: classify links, junctions and other reparse points without following them`

---

### Task 14: Bounded retry for renames and removals (module, clippy rule, core sweep)

**Files:**
- Create: `crates/scenery-core/src/fs_retry.rs`, `crates/scenery-core/src/fs_retry_tests.rs`
- Modify: `clippy.toml`, `crates/scenery-core/src/lib.rs`, every product `std::fs::rename` and `remove_dir_all` in `scenery-core` (clippy lists them); `crates/scenery-{daemon,mcp,cli,agent}/src/{lib.rs or main.rs}` (a crate-level `#![allow(clippy::disallowed_methods)]` with the comment `// fs_retry sweep: Task 15 of the Windows files plan removes this.`)

**Interfaces:**
- Consumes: `reparse::classify` (Task 13).
- Produces:

```rust
/// Windows: ERROR_SHARING_VIOLATION (32), ERROR_LOCK_VIOLATION (33), ERROR_ACCESS_DENIED (5) on a
/// rename or delete, ERROR_DIR_NOT_EMPTY (145) right after a child delete. Unix: never.
pub fn is_transient(e: &std::io::Error) -> bool;
/// The waits between the 10 attempts (about 1.1 s in all).
pub const RETRY_WAITS_MS: [u64; 9] = [10, 20, 40, 80, 160, 200, 200, 200, 200];
/// The final error names the path: "<path> is in use by another program (tried for about a second)".
pub fn rename(from: &Path, to: &Path) -> std::io::Result<()>;
/// Never follows a link at `p` or inside it (a link is removed as a link). Windows: clears
/// FILE_ATTRIBUTE_READONLY on each entry before deleting it; a non-link reparse point anywhere in the
/// tree fails the call with ErrorKind::Other naming that entry, before anything is deleted.
pub fn remove_dir_all(p: &Path) -> std::io::Result<()>;
pub fn remove_file(p: &Path) -> std::io::Result<()>;
pub fn remove_dir(p: &Path) -> std::io::Result<()>;
```

- Produces: `clippy.toml` adds `std::fs::rename` and `std::fs::remove_dir_all` (reason "use scenery_core::fs_retry"). `fs_retry.rs` is the one `#[allow]`; a site that acts only on a file Scenery just created in its own private temp folder (for example `atomic_file`'s temp) may carry `#[allow(clippy::disallowed_methods)]` with a one-line reason.

Plan's calls (design: retry counts are the builder's): about a second, long enough for Defender, the indexer and an editor's save, short enough that a held file fails within one sync tick, by name. `ERROR_ACCESS_DENIED` is retried because Defender and pending deletes report it for a moment; a real permission error therefore takes about a second to fail.

- [ ] **Step 1: Write the failing tests** (Windows unless stated):

```rust
#[test] fn rename_waits_out_a_short_hold() { /* a thread opens dir/a with share_mode(0), drops it after 150 ms; rename(a, b) is Ok */ }
#[test] fn sharing_violation_beyond_the_budget_names_the_file() {
    // hold dir/a 3 s; rename returns Err within 2 s; err.to_string() contains "a" and "in use"
}
#[test] fn remove_dir_all_clears_read_only_files() { /* dir/x.txt readonly; remove_dir_all(dir) Ok; dir gone */ }
#[test] fn remove_dir_all_leaves_a_junction_target() {
    // dir/j a junction (mklink /J) to an outside folder holding keep.txt; remove_dir_all(dir) Ok; keep.txt there
}
#[cfg(unix)] #[test] fn unix_never_retries() { assert!(!is_transient(&std::io::Error::from_raw_os_error(16))); }
```

  The non-link reparse refusal is tested through a test-only classifier seam: `#[cfg(test)] fn remove_dir_all_with(p, classify: impl Fn(&Path) -> io::Result<Entry>)`, and `a_non_link_reparse_point_stops_the_removal_before_any_delete` passes a classifier that answers `OtherReparse` for `dir/b/cloud.txt`: Err names `cloud.txt`; `dir/a.txt` still exists.
- [ ] **Step 2: Run to verify they fail.** `scripts/win-check.sh run -- cargo test -p scenery-core --lib fs_retry -- --test-threads=1`. Expected: FAIL to compile.
- [ ] **Step 3: Implement** the module and the `scenery-core` sweep.
- [ ] **Step 4: Run to verify they pass.** Same command; `scripts/win-check.sh clippy`; `scripts/win-check.sh test`; macOS `cargo clippy --workspace --locked -- -D warnings` and `cargo test --workspace -- --test-threads=1`. Expected: PASS, clippy clean.
- [ ] **Step 5: Commit.** `windows: renames and tree removals retry sharing violations and clear read-only (core)`

---

### Task 15: Bounded retry in the daemon, MCP, CLI and tray crates

**Files:**
- Modify: every product `std::fs::rename` and `remove_dir_all` in `scenery-daemon`, `scenery-mcp`, `scenery-cli`, `scenery-agent`; remove the four crate-level allows Task 14 added

**Interfaces:**
- Consumes: `fs_retry` (Task 14).
- Produces: no raw rename or tree removal in product code.

- [ ] **Step 1: Write the failing check.** Remove the four allows. `cargo clippy --workspace --locked -- -D warnings`. Expected: FAIL, listing each site.
- [ ] **Step 2: Implement.** Replace each site; record in the report any site given a reasoned `#[allow]`.
- [ ] **Step 3: Run to verify.** macOS `cargo clippy --workspace --locked -- -D warnings` and `cargo test --workspace -- --test-threads=1`; `scripts/win-check.sh clippy`; `scripts/win-check.sh test`. Expected: PASS; `grep -rn "fs_retry sweep: Task 15" crates` prints nothing.
- [ ] **Step 4: Commit.** `windows: every rename and tree removal goes through fs_retry`

---

### Task 16: Replace a file and keep its access list (`write_atomic` on Windows)

**Files:**
- Modify: `crates/scenery-core/src/atomic_file.rs`
- Test: `atomic_file.rs` tests

**Interfaces:**
- Consumes: `fs_retry::is_transient`, `RETRY_WAITS_MS` (Task 14), `reparse::classify` (Task 13).
- Produces (Windows): `write_atomic(path, contents, new_file_mode)` writes the temp file as today (unshared, owner-only when Plan 2's rule says so), then:
  - `path` absent: `MoveFileExW(tmp, path, MOVEFILE_WRITE_THROUGH)`.
  - `path` a regular file: `ReplaceFileW(path, tmp, NULL, REPLACEFILE_IGNORE_MERGE_ERRORS, ..)`, both `\\?\`-prefixed, keeping `path`'s access list, owner, attributes, creation time and short name; a read-only target is refused by Windows and returned. Transient errors, `ERROR_UNABLE_TO_REMOVE_REPLACED` (1175) and `ERROR_UNABLE_TO_MOVE_REPLACEMENT` (1176) are retried with `RETRY_WAITS_MS`, then returned; `path` is left as it was. The temp file is removed on every failure.
  - `path` a link or other reparse point: refused, `ErrorKind::InvalidInput`, "<path> is a link; Scenery does not write through it". Unix unchanged (it replaces a symlink).
- Produces: the doc comment states the Windows rule.

- [ ] **Step 1: Write the failing tests** (Windows):

```rust
#[test] fn replace_keeps_the_access_list_and_attributes() {
    // target with SDDL "D:P(A;;FA;;;<user>)(A;;FR;;;BU)" and FILE_ATTRIBUTE_HIDDEN;
    // write_atomic(target, b"new", None); content "new"; DACL read back equals the original; still hidden
}
#[test] fn sharing_violation_is_retried_then_named() {
    // (a) holder without FILE_SHARE_DELETE released after 150 ms: Ok, content new;
    // (b) held 3 s: Err within 2 s naming the file; content still the old bytes; no ".vh-tmp" left in the folder
}
#[test] fn replace_refuses_a_junction_target() { /* target is a junction: Err InvalidInput; junction and target untouched */ }
#[test] fn replace_works_past_max_path() { /* folders nested to 300 characters; write twice; content correct */ }
```

- [ ] **Step 2: Run to verify they fail.** `scripts/win-check.sh run -- cargo test -p scenery-core --lib atomic_file -- --test-threads=1`. Expected: FAIL (the DACL becomes the temp file's, hidden is lost, a held target fails at once, the junction is written through).
- [ ] **Step 3: Implement.** Every `unsafe` block has a `// SAFETY:` comment.
- [ ] **Step 4: Run to verify they pass.** Same command; macOS `cargo test -p scenery-core --lib atomic_file`. Expected: PASS; Plan 2's `temp_file_cannot_be_opened_by_a_second_handle` and the owner-only tests still pass.
- [ ] **Step 5: Commit.** `windows: write_atomic replaces in place, keeping the access list, and waits out sharing violations`

---

### Task 17: The link module: junctions and the active version link

**Files:**
- Create: `crates/scenery-core/src/links.rs`, `crates/scenery-core/src/links_tests.rs`
- Modify: `crates/scenery-core/src/lib.rs`, `clippy.toml`
- Modify (callers): `crates/scenery-daemon/src/managed_paths/links.rs` (`LinkMode` `:35`, `link_dir` `:58`, `unlink_dir` `:157`, `link_is_intact` `:178`, both `symlink_dir` `:327`/`:332`), `crates/scenery-core/src/installer.rs` (the `target_family = "unix"` skip at `:66`, `symlink_version_dir` `:128`, both `link_active` `:445`/`:452`), `crates/scenery-daemon/src/sync/reconciler.rs` (both `link_active_dir` `:4023`/`:4030`), `managed_paths/tracked.rs` (`restore_link` `:440`), `managed_paths/sync_use.rs` (`:491`), `crates/scenery-cli/src/sync_choose.rs` (`:416`)

**Interfaces:**
- Consumes: `reparse` (Task 13), `fs_retry` (Task 14), `path_key` (Task 5).
- Produces:

```rust
/// Unix: a symlink. Windows: a junction to the absolute, normalised `target` (CreateDirectoryW, then
/// FSCTL_SET_REPARSE_POINT with a mount-point buffer, substitute `\??\X:\...`, print `X:\...`); a
/// half-made link folder is removed on failure. A UNC or non-local target fails, which callers read as "use a copy".
pub fn create_dir_link(target: &Path, link: &Path) -> std::io::Result<()>;
/// Removes the link itself (Unix remove_file; Windows remove_dir for a junction or directory symlink,
/// remove_file for a file symlink) through fs_retry. Anything that is not a link: InvalidInput, untouched.
pub fn remove_link(p: &Path) -> std::io::Result<()>;
/// read_link, normalised.
pub fn read_target(p: &Path) -> std::io::Result<PathBuf>;
pub fn is_link(p: &Path) -> bool;
/// `link` is a link whose resolved target is the same place as `target` (canonical forms, same_place).
pub fn points_at(link: &Path, target: &Path) -> bool;
/// The versioned layout's `active` link (and the `--link` version dir). Same rules as create_dir_link;
/// replaces an existing `active` link, never a real folder.
pub fn set_active(version_dir: &Path, active: &Path) -> std::io::Result<()>;
/// Debug builds: "1" makes create_dir_link fail with ERROR_PRIVILEGE_NOT_HELD (1314), so box tests reach Copy.
pub const NO_DIR_LINKS_ENV: &str = "SCENERY_TEST_NO_DIR_LINKS";
```

- Produces: the daemon's `LinkMode` becomes `{ Link, Copy }`; `link_dir` tries `create_dir_link` and falls back to Copy on any error (the attempt is the test). `link_is_intact` is `points_at`. `restore_link` makes a junction on Windows and returns `false` with a warning when it cannot (today it returns `true` without a link). The installer's and reconciler's active links call `set_active`; `require_unix_for_now("installer: active link")` (`installer.rs:453`) and `("reconciler: active link")` (`reconciler.rs:4031`) are deleted.
- Produces: `clippy.toml` adds `std::os::unix::fs::symlink`, `std::os::windows::fs::symlink_dir`, `std::os::windows::fs::symlink_file` (reason "use scenery_core::links").

Plan's call: the link module lives in `scenery-core` (design section 6); the daemon keeps ownership and backups in `managed_paths::links`, built on it.

- [ ] **Step 1: Write the failing tests.**

```rust
// links_tests.rs (all platforms unless stated)
#[test] fn dir_link_round_trips() {
    // create_dir_link(t/target, t/link); is_link(link); read_target == normalize(t/target); points_at(link, target);
    // t/link/SKILL.md readable; remove_link(link) Ok; target/SKILL.md still there
}
#[cfg(windows)] #[test] fn windows_dir_link_is_a_junction() { /* reparse::classify(link) == Link(Junction) */ }
#[cfg(windows)] #[test] fn junction_to_a_unc_target_fails_cleanly() {
    // create_dir_link(r"\\localhost\C$\<temp>\t", t/link) is Err; t/link does not exist afterwards
}
#[test] fn remove_link_refuses_a_real_folder() { /* Err InvalidInput; folder and contents untouched */ }
#[cfg(windows)] #[test] fn points_at_ignores_case_and_verbatim_prefix() { /* link to C:\..\Target compared with c:\..\target */ }
#[cfg(windows)] #[test] fn junction_past_max_path() { /* target and link 300 characters deep */ }
#[test] fn set_active_replaces_a_link_never_a_folder() {
    // active is a link to v1: set_active(v2, active) points at v2; active a real folder: Err, folder untouched
}
// crates/scenery-daemon/src/managed_paths/links_tests.rs
#[test] fn link_dir_makes_a_link_where_it_can() { /* LinkMode::Link */ }
#[cfg(windows)] #[test] fn link_dir_falls_back_to_copy_when_no_link_can_be_made() {
    // NO_DIR_LINKS_ENV=1: LinkMode::Copy; the copy's survey equals canonical's
}
// installer.rs tests
#[test] fn install_points_active_at_the_version() { /* links::points_at(active, versions/<v>) */ }
```

  Un-gate the 6 `managed_paths/links_tests.rs` tests and the 8 "active link is not built yet" tests (`updater.rs` 4, `executor.rs` 3, `installer.rs` 1), switching their directory links to `create_dir_link`. A test that needs a file symlink stays `#[cfg(unix)]`, re-labelled `// Windows: a file symlink needs Developer Mode or elevation (design section 6).`
- [ ] **Step 2: Run to verify they fail.** `scripts/win-check.sh run -- cargo test -p scenery-core -p scenery-daemon --lib -- links installer updater executor --test-threads=1`. Expected: FAIL to compile.
- [ ] **Step 3: Implement**, then the callers.
- [ ] **Step 4: Run to verify they pass.** Same command; `scripts/win-check.sh clippy`; `scripts/win-check.sh test`; macOS `cargo test --workspace -- --test-threads=1` and clippy. Expected: PASS; `grep -rn "active link is not built yet" crates` prints nothing.
- [ ] **Step 5: Commit.** `windows: one link module; skills and the active version link use junctions`

---

### Task 18: No raw canonicalize comparisons

**Files:**
- Modify: `clippy.toml`; every product `fs::canonicalize`, `Path::canonicalize` and camino `canonicalize_utf8` site (about 69; for example `crates/scenery-core/src/importer.rs:249` `canonical_utf8`, `scenery-mcp/src/authoring_tools.rs`'s path check)

**Interfaces:**
- Consumes: `path_key::canonical`, `same_place`, `starts_with` (Task 5), `links::points_at` (Task 17).
- Produces: `clippy.toml` adds `std::fs::canonicalize`, `std::path::Path::canonicalize` and `camino::Utf8Path::canonicalize_utf8` (reason "use scenery_core::path_key::canonical; compare with same_place or starts_with"). Each site calls `path_key::canonical`; each comparison of canonical paths goes through `same_place` or `starts_with`. A site that compares under the home on Windows becomes case-insensitive.

- [ ] **Step 1: Write the failing check and test.** Add the entries; clippy fails listing the sites. Add `#[cfg(windows)] fn authoring_path_check_accepts_a_differently_cased_home()` in `authoring_tools_tests.rs`'s pure helpers: a `path` argument `c:\users\<name>\.agents\skills\x` is accepted when the home is `C:\Users\<Name>` (helper only; the tool itself stays held until Task 25).
- [ ] **Step 2: Implement.**
- [ ] **Step 3: Run to verify.** macOS clippy and `cargo test --workspace -- --test-threads=1`; `scripts/win-check.sh clippy`; `scripts/win-check.sh test`. Expected: PASS.
- [ ] **Step 4: Commit.** `windows: canonical paths are compared through path_key, never raw`

---

### Task 19: Reparse safety in walks, copies, packs and unpacks

**Files:**
- Modify: `crates/scenery-core/src/safe_copy.rs` (`make_symlink`, `copy_tree_with` `:81`, `CopyStats` `:47`), `skill_tree.rs` (`walk`, `survey` `:107`, `survey_full` `:116`), `pack.rs` (`append_skill_tree_with` `:106`, `collect_tree_files` `:273`), `safe_unpack.rs` (`unpack_cskill_archive` `:40` path checks)
- Test: their test modules

**Interfaces:**
- Consumes: `reparse::classify`, `links::create_dir_link` (Tasks 13, 17).
- Produces: `CopyStats.skipped: Vec<String>`, each `"<relative / path> (<reason>)"`, reason `file_link_needs_privilege` or `not_a_link_reparse_point`.
- Produces (Windows) `safe_copy`: a junction is copied as a junction to the same target; a directory symlink is made as a junction to the same target; a file symlink that cannot be made (`ERROR_PRIVILEGE_NOT_HELD`) is copied as its target's content when the target resolves inside the copied tree, otherwise skipped and recorded (design section 6, "never hard-fail"). A non-link reparse point is skipped and recorded, never opened.
- Produces (all walkers, Windows): `skill_tree::walk`, `pack`, `collect_tree_files` treat `Entry::OtherReparse` like a link they do not follow: not read; hashed as `(rel, "reparse:<tag hex>")`; listed in `TreeSurvey.symlinks`, so auto-manage, hand-over and upload hold such a skill as they hold a linked one; the pack refuses it as it refuses an escaping link.
- Produces (debug builds): `SCENERY_TEST_NO_FILE_LINKS=1` makes the file-symlink step fail with 1314, so the elevated box reaches the fallback.

- [ ] **Step 1: Write the failing tests** (Windows twins of the Unix refusal tests; every junction is made with `links::create_dir_link`):

```rust
// safe_copy tests
#[cfg(windows)] #[test] fn copy_keeps_a_junction_as_a_junction() {
    // src/docs a junction to <tmp>/outside; copy_tree(src, dest): classify(dest/docs) == Link(Junction),
    // read_target(dest/docs) == read_target(src/docs); <tmp>/outside not copied (dest has no outside files)
}
#[cfg(windows)] #[test] fn unmakeable_file_link_inside_the_tree_is_copied_as_content() {
    // SCENERY_TEST_NO_FILE_LINKS=1; src/alias.md -> src/real.md: dest/alias.md is a regular file with real.md's bytes; stats.skipped empty
}
#[cfg(windows)] #[test] fn unmakeable_file_link_outside_the_tree_is_skipped_and_recorded() {
    // stats.skipped == ["alias.md (file_link_needs_privilege)"]; Ok
}
// pack tests
#[cfg(windows)] #[test] fn pack_refuses_a_junction_that_points_outside_the_skill() {
    // skill/docs junction to <tmp>/outside: pack_dir_to_tar_gz Err is PackRefused naming "docs"
}
#[cfg(windows)] #[test] fn append_skill_tree_refuses_an_escaping_junction() { /* same tree: Err, the builder holds no member under docs/ */ }
// skill_tree tests
#[cfg(windows)] #[test] fn survey_lists_a_junction_and_never_walks_it() {
    // symlinks == ["docs"]; a file under <tmp>/outside is not in the file count
}
#[test] fn other_reparse_is_listed_not_read() {
    // through skill_tree's #[cfg(test)] classifier seam: an entry classified OtherReparse { tag } is in symlinks,
    // hashed as "reparse:<tag>", and its bytes are never opened (the seam's open counter stays 0)
}
// safe_unpack tests
#[cfg(windows)] #[test] fn unpack_refuses_a_junction_in_the_unpack_path() {
    // dest/sub is a junction to <tmp>/outside; unpacking a member sub/x.md: Err; <tmp>/outside stays empty
}
```

- [ ] **Step 2: Run to verify they fail.** `scripts/win-check.sh run -- cargo test -p scenery-core --lib -- junction unmakeable other_reparse --test-threads=1`. Expected: FAIL (copy hard-fails on the file link; walkers follow the junction).
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to verify they pass.** Same command; `scripts/win-check.sh test`; macOS `cargo test -p scenery-core -- --test-threads=1`. Expected: PASS; the Unix symlink refusal tests unchanged.
- [ ] **Step 5: Commit.** `windows: walks, copies, packs and unpacks never follow junctions or reparse points`

---

### Task 20: Reparse safety in removals, bundle folders, flushes, backups and revoke

**Files:**
- Modify: `crates/scenery-core/src/bundle_dir.rs` (fallback `BundleDir` `:212`), `restore_journal.rs` (`backup_path_for`, `backup_tree_to`), `crates/scenery-daemon/src/managed_paths/durable.rs` (`sync_path` `:30`, `sync_tree` `:38`), `managed_paths/pusher.rs` (`remove_skill_inner`, `remove_skill_for_revoke` and the other tree removals)
- Test: `bundle_dir.rs` tests, `restore_journal.rs` tests, `durable.rs` tests, `crates/scenery-daemon/src/managed_paths/pusher_revoke_tests.rs`

**Interfaces:**
- Consumes: `fs_retry::remove_dir_all` (its reparse refusal), `reparse::classify`, `links` (Tasks 13 to 17), `safe_copy` (Task 19).
- Produces: `fs_retry::remove_dir_all` is the only tree removal in the pusher, rollback, put-back, takeover and revoke paths. When it refuses because of a non-link reparse point, the revoke and removal paths move the whole tool folder into `restore-backups/<ts>/reparse-held/<slug>` with `fs_retry::rename` and a restore journal entry (`file_delete`, `detail.reason = "held_reparse_point"`), and delete nothing (owner answer 5). A rename across volumes is not attempted: it fails, the folder stays, and the error names it.
- Produces (Windows) `BundleDir` fallback: before each create it classifies every component from the bundle root down and refuses a link or reparse point among them; files are created with `create_new` and `FILE_FLAG_OPEN_REPARSE_POINT`.
- Produces (Windows) `durable`: files are flushed through a handle opened for write (no truncate, share read, write and delete); folders are not flushed (NTFS journals metadata, and a folder handle needs backup semantics). Unix unchanged.

- [ ] **Step 1: Write the failing tests.**

```rust
// pusher_revoke_tests.rs
#[cfg(windows)] #[test] fn revoke_never_deletes_through_an_inner_junction() {
    // HomeOverride; catalog skill x installed by the pusher (marker row + sidecar naming the install: the
    // proves_own_dir proof that holds after the user adds a junction); user adds x/docs, a junction to
    // <home>/Documents/keep holding keep.txt; remove_skill_for_revoke("x"): Ok; ~/.agents/skills/x gone;
    // keep.txt still there; the backup holds docs as a junction (classify == Link(Junction)), not a copy of keep.txt
}
#[test] fn removal_that_meets_a_held_reparse_point_moves_the_folder_whole() {
    // fs_retry's classifier seam answers OtherReparse for x/cloud.txt: remove_skill_for_revoke("x") Ok;
    // ~/.agents/skills/x gone; restore-backups/<ts>/reparse-held/x holds cloud.txt and every other file;
    // a journal entry with reason "held_reparse_point"; nothing deleted
}
// bundle_dir tests
#[cfg(windows)] #[test] fn bundle_dir_refuses_a_junction_parent() {
    // out/sub a junction to <tmp>/outside: BundleDir::open_or_create(out).subdir("sub") Err; <tmp>/outside stays empty
}
// durable tests
#[cfg(windows)] #[test] fn sync_tree_flushes_a_tree_on_windows() { /* Ok on a tree with files and folders */ }
// restore_journal tests
#[cfg(windows)] #[test] fn journal_backup_of_a_tree_with_a_junction_keeps_the_junction() {
    // backup_tree_to(src with docs junction, dest): classify(dest/docs) == Link(Junction)
}
```

- [ ] **Step 2: Run to verify they fail.** `scripts/win-check.sh run -- cargo test -p scenery-core -p scenery-daemon --lib -- inner_junction held_reparse junction_parent sync_tree_flushes keeps_the_junction --test-threads=1`. Expected: FAIL (`sync_tree` cannot open a folder; the pusher's tree is gated or deletes; the bundle writes through).
  Note: `pusher_revoke_tests.rs` is pulled in under a home-faking gate; this task un-gates that module for Windows (it uses `HomeOverride` since Task 3) and re-labels any test in it that still needs a later task with that task's reason.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to verify they pass.** Same command; `scripts/win-check.sh test`; macOS `cargo test -p scenery-core -p scenery-daemon -- --test-threads=1`. Expected: PASS.
- [ ] **Step 5: Commit.** `windows: removals never delete through junctions; a held cloud file moves the tool whole into backups`

---

### Task 21: The same tree hash everywhere, and executable bits recorded on Windows

**Files:**
- Create: `crates/scenery-core/src/exec_bit.rs`, `crates/scenery-core/src/exec_bit_tests.rs`, `crates/scenery-core/tests/tree_hash_golden.rs`, `crates/scenery-core/tests/fixtures/tree_hash/vectors.json`
- Modify: `crates/scenery-core/src/state.rs` (table `exec_bits`), `skill_tree.rs` (`walk`), `pack.rs` (`is_executable` `:280`, tar modes), `safe_unpack.rs` (`make_executable` `:133`/`:145`, now by path), `safe_copy.rs` (copies the rows), `fs_retry.rs` (rename carries rows, removals drop them), `crates/scenery-daemon/src/managed_paths/pusher.rs` (`:2118-2125`), `skill_merge.rs` (`set_exec` `:219`/`:225`), `skill_tree_cache_tests.rs` and `drift_tests.rs` (separator gates), `.github/workflows/ci.yml`

**Interfaces:**
- Consumes: `path_key::stored`, `rel_slash` (Task 5), `fs_retry` (Tasks 14, 15), `safe_copy` (Task 19).
- Produces: table `CREATE TABLE IF NOT EXISTS exec_bits (path TEXT PRIMARY KEY, executable INTEGER NOT NULL)` in `state.db`, keyed by `path_key::stored` of the file. A row exists only where the recorded bit differs from the `#!` rule.

```rust
/// Unix: owner-execute bit (mode & 0o100), exactly as today. Windows: the exec_bits row for `path`
/// when there is one, else whether the file starts with `#!`.
pub fn is_executable(path: &Path, meta: &std::fs::Metadata) -> bool;
/// Unix: today's chmod rule. Windows: writes or deletes the row (deleted when `executable` equals the `#!` rule).
pub fn set_executable(path: &Path, executable: bool) -> std::io::Result<()>;
/// Windows bookkeeping, no-ops on Unix: rows under `from` move to `to`; rows under `src` are copied to `dest`;
/// rows under `p` are dropped. A failure to update rows is logged at warn; the file operation is not undone.
pub fn moved(from: &Path, to: &Path); pub fn copied(src: &Path, dest: &Path); pub fn removed(p: &Path);
```

- Produces: one read connection per process, reopened when the data folder changes; reads open `state.db` with `open_read_only_no_new_files` and, when it does not exist, use the `#!` rule (so `inventory` and `scan` create nothing); writes open it read-write. A survey reads the rows under its root in one query.
- Produces: `skill_tree::walk` hashes `rel_slash(child_rel)` and `exec_bit::is_executable`; `pack` writes `/` member paths and modes `0o755`/`0o644` from `is_executable` (folders `0o755`); `safe_unpack`, the pusher and `skill_merge::set_exec` call `set_executable`; `fs_retry::rename` calls `moved`, `safe_copy::copy_tree_with` calls `copied`, `fs_retry` removals call `removed`.
- Produces: `vectors.json`: 12 trees `{"name", "files": [{"path", "content_b64", "exec"}], "dirs": [..], "expected_tree_hash", "expected_full_tree_hash"}` covering nested folders, an executable script with and without `#!`, a non-executable file starting with `#!`, an empty folder, `.git`, `node_modules`, a secret-named file, NFC Unicode names, names that sort differently by byte and by case. No links (link hashing stays covered by the Unix tests). Hashes generated once on macOS from today's code.

Plan's call (design section 7, "a record ... stored per file"): the record is a `state.db` table keyed by the stored path, not a file-system attribute, so an editor that saves by replacing the file keeps the bit. It follows the file through Scenery's own renames, copies and removals because all of them now go through `fs_retry` and `safe_copy`. A file moved by something else loses its row and falls back to the `#!` rule; if that changes its bit, drift reports an edit, which is visible, not silent.

- [ ] **Step 1: Write the failing tests.**

```rust
// tests/tree_hash_golden.rs (every platform)
#[test] fn golden_tree_hashes_match() {
    // per vector: build it in a temp dir (HomeOverride for the data folder), set_executable per file,
    // survey(dir).tree_hash == expected_tree_hash, survey_full(dir).tree_hash == expected_full_tree_hash
}
// safe_unpack tests (Windows)
#[cfg(windows)] #[test] fn unpacked_skill_rehashes_to_the_registry_hash() {
    // tar.gz with scripts/run (mode 0o755, no #!) and SKILL.md 0o644; unpack; survey(dest).tree_hash equals
    // the checked-in Unix hash of that tree; is_executable(run) true
}
#[cfg(windows)] #[test] fn repack_carries_the_recorded_bits() { /* member modes 0o755 for run, 0o644 for SKILL.md; paths use '/' */ }
#[cfg(windows)] #[test] fn the_bit_follows_a_scenery_rename_and_copy() {
    // set_executable(a/run, true); fs_retry::rename(a, b): is_executable(b/run); copy_tree(b, c): is_executable(c/run);
    // fs_retry::remove_dir_all(b): the row for b/run is gone
}
#[cfg(windows)] #[test] fn a_windows_authored_script_counts_by_shebang() { /* "#!/bin/sh\n" true; "echo" false; no rows */ }
#[test] fn reading_creates_no_state_db() { /* HomeOverride, no data folder; is_executable on a temp file; no state.db exists */ }
```

  Un-gate `skill_tree.rs` `hash_sees_the_exec_bit` (its Windows arm uses `set_executable`) and the separator-gated tests in `skill_tree_cache_tests.rs` and `drift_tests.rs`.
- [ ] **Step 2: Run to verify they fail.** macOS first: `cargo test -p scenery-core --test tree_hash_golden` must PASS (it pins today's hashes; a failure means the vectors are wrong, not the code). Then `scripts/win-check.sh run -- cargo test -p scenery-core --test tree_hash_golden --lib -- unpacked_skill repack the_bit_follows a_windows_authored golden_tree_hashes reading_creates --test-threads=1`. Expected: FAIL on Windows (backslash paths, exec always 0).
- [ ] **Step 3: Implement.** Add `cargo test -p scenery-core --test tree_hash_golden --locked` to the Linux and the `windows` jobs of `.github/workflows/ci.yml`.
- [ ] **Step 4: Run to verify they pass.** Same commands; Linux through CI after push. Expected: PASS on macOS, Linux and Windows with the same vectors.
- [ ] **Step 5: Commit.** `windows: tree hashes match Unix byte for byte; exec bits recorded per file`

---

### Task 22: Copy mode that can ship (every platform)

**Files:**
- Modify: `crates/scenery-daemon/src/managed_paths/links.rs` (`backup_and_remove` `:356`, new `prune_link_backups`), `managed_paths/drift.rs` (`check_link_integrity` `:1375`)
- Test: `links_tests.rs`, `drift_tests.rs`

**Interfaces:**
- Consumes: `LinkMode::{Link, Copy}`, `links::points_at` (Task 17), `fs_retry::remove_dir_all`.
- Produces: `pub fn prune_link_backups(home: &Path, name: &str, keep: usize) -> Result<usize>`: among the `~/.claude/.scenery-backup/<ts>/links/<name>` folders, keeps the newest `keep` by `<ts>`, removes the others, then removes `<ts>/links` and `<ts>` when empty; returns how many it removed. `backup_and_remove` calls it with `keep = 3` after each new backup, on every platform (owner answer 3).
- Produces: `check_link_integrity` compares a real folder at the link path with the canonical skill by the whole-tree hash (`skill_tree::survey`), not only `SKILL.md`.

This closes the board card "prune link_dir/unlink_dir backups" (design section 6).

- [ ] **Step 1: Write the failing tests.**

```rust
#[test] fn copy_mode_keeps_three_backups() {
    // HomeOverride; five diverging relinks of one copy; exactly 3 folders under .scenery-backup/*/links/<name>, the newest three
}
#[test] fn pruning_never_touches_another_skills_backups() { /* backups of "other" stay */ }
#[test] fn copy_mode_drift_sees_an_edit_outside_skill_md() {
    // canonical and a Copy-mode copy; edit copy/scripts/run.sh; check_link_integrity(slug, skill_md_hash) == Ok(false)
}
```

- [ ] **Step 2: Run to verify they fail.** `cargo test -p scenery-daemon --lib -- copy_mode pruning_never` on macOS; the same on the box with `--test-threads=1`. Expected: FAIL (five backups kept; an edit outside `SKILL.md` reads clean).
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to verify they pass.** Same commands. Expected: PASS.
- [ ] **Step 5: Commit.** `skills: copy-mode links keep three backups and drift on the whole tree`

---

### Task 23: A catalog skill never takes a user's folder that differs only by case (every platform)

**Files:**
- Modify: `crates/scenery-daemon/src/managed_paths/pusher.rs` (`push_skill` `:352`, `push_skill_files` `:399`), `crates/scenery-daemon/src/sync/reconciler.rs` (reports the failure)
- Test: `managed_paths/pusher_tests.rs`, `sync/reconciler_tests.rs`

**Interfaces:**
- Consumes: `path_key::case_variant` (Task 5), `marker::proves_own_dir`.
- Produces: before writing `~/.agents/skills/<slug>` or the link at `~/.claude/skills/<slug>`, the pusher calls `case_variant(root, slug)`; a `Some(existing)` that `proves_own_dir` does not claim stops the install with nothing written and the error `NameCaseCollision { slug, existing }`, displayed as "A folder named <existing> is already in <masked root> and differs from <slug> only in capital letters. Scenery left it alone; rename it to install <slug>." The reconciler reports the install `failed` with that text (masked and guarded). The decision is read from the file system at run time, never from `cfg` (owner answer 6: the user's folder wins, on Mac too).

- [ ] **Step 1: Write the failing tests.**

```rust
#[test] fn catalog_install_refuses_a_user_folder_differing_only_by_case() {
    // HomeOverride; the user's own ~/.agents/skills/MySkill (no marker row); push_skill("myskill", ..):
    // if root/myskill resolves (case-insensitive FS: Windows, default macOS): Err NameCaseCollision{existing:"MySkill"},
    // MySkill/SKILL.md bytes unchanged, no myskill link in ~/.claude/skills;
    // else (Linux): Ok and both folders exist
}
#[test] fn scenerys_own_folder_in_another_case_is_not_a_collision() {
    // the existing folder carries Scenery's marker row and sidecar for this install: push_skill proceeds as today
}
#[tokio::test] async fn case_collision_is_reported_failed_with_the_folder_name() {
    // reconciler Install on a case-insensitive FS: mockito PATCH body {"state":"failed","error_message": contains "MySkill"}
}
```

- [ ] **Step 2: Run to verify they fail.** `cargo test -p scenery-daemon --lib -- case_collision differing_only_by_case own_folder_in_another_case` on macOS. Expected: FAIL (today the install proceeds over `MySkill`).
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to verify they pass.** Same command; on the box after Task 24 lifts the pusher, the same tests run in its Step 4. Expected: PASS on macOS.
- [ ] **Step 5: Commit.** `skills: a catalog install never takes a user's folder that differs only by case`

---

### Task 24: Lift the daemon's skill-folder holds; hold client configs for Plan 4

**Files:**
- Modify: `crates/scenery-core/src/platform.rs` (add the functions below), `crates/scenery-daemon/src/lib.rs` (`:478`, `:500`, `:534`, `:569`, `:657`, `:3217`; the wire loop's `if cfg!(windows)` `:978` unchanged), `sync/sse_client.rs:857`, `sync/reconciler.rs:502`, `managed_paths/tracked.rs:538`, `managed_paths/mod.rs:175`, `:296`, `managed_paths/pusher.rs` (`push_mcp` `:1448` and every plugin method start with `require_client_config_ready`)
- Test: `platform.rs` tests, `pusher_tests.rs`, `reconciler_tests.rs`, `drift_tests.rs`, `discoveries_upload_tests.rs`

**Interfaces:**
- Produces (`platform.rs`):

```rust
/// Err(PlatformNotReady) on Windows until the Clients plan; Ok elsewhere. Same warn-once rule as
/// require_client_files_ready. Holds every write of a client config file (~/.claude.json and every other
/// MCP config, Claude Code's settings.json and plugin files), the MCP and plugin events, and the legacy
/// uninstall_claude_skills clean-up.
pub fn require_client_config_ready(what: &'static str) -> Result<(), PlatformNotReady>;
/// Err(WINDOWS_NOT_READY) on Windows until the Package plan; Ok elsewhere. Holds `scenery uninstall`.
pub fn require_package_ready(what: &'static str) -> anyhow::Result<()>;
pub const NOT_OFFERED_ON_WINDOWS: &str =
    "This command is not offered on Windows. Scenery on Windows is managed from the Scenery portal and the tray icon.";
/// Err(NOT_OFFERED_ON_WINDOWS) on Windows, for good; Ok elsewhere.
pub fn not_offered_on_windows(command: &str) -> anyhow::Result<()>;
/// Renamed from is_path_masking_hold in Task 12: WINDOWS_NOT_READY or PlatformNotReady in the chain.
pub fn is_platform_hold(e: &anyhow::Error) -> bool;
```

- Produces, site by site (rule: a site whose writes all stay in a skills root or Scenery's data folder is lifted; a site that edits a client config is held by `require_client_config_ready`; a mixed site is split at the config step):

| Site | Plan 3 |
|---|---|
| `lib.rs:478` start-up conversion recovery | lifted |
| `lib.rs:500` start-up MCP entry push | held (config) |
| `lib.rs:534` drift scanner | lifted; MCP and plugin marker kinds are skipped while the config gate holds |
| `lib.rs:569` discoveries scanner | lifted (skills auto-manage, hand-over, revoked-reappear; MCP entries are read and reported, never written) |
| `lib.rs:657` managed-paths pusher | lifted; `push_mcp` and every plugin method held (config) |
| `lib.rs:3217` skill lifecycle and updates | lifted |
| `sse_client.rs:857` drift resolution | lifted for skills; an MCP or plugin resolution held, nothing recorded as done |
| `reconciler.rs:502` reconciler | skill `Install`, `Deactivate`, `Purge`, `Revoke`, `Reactivate` and snapshot-derived skill work lifted, with status reports; MCP and plugin events and their snapshot work held as Plan 2 held them |
| `tracked.rs:538` tracked kill switch | lifted |
| `mod.rs:175` signed-in setup | built-in skill write lifted; `migrate_existing` held (config) and the done flag stays unset until it runs |
| `mod.rs:296` start-up file work | `push_missing_active_skills` and `native_cleanup::cleanup_native_markers` for skill markers lifted; `repair_stale_mcp_entries`, `uninstall_claude_skills` and plugin marker clean-up held (config) |

- [ ] **Step 1: Write the failing tests.**

```rust
// pusher_tests.rs (Windows)
#[cfg(windows)] #[test] fn push_skill_links_claude_code_through_a_junction() {
    // HomeOverride; push_skill("demo", ..); ~/.agents/skills/demo/SKILL.md exists;
    // reparse::classify(~/.claude/skills/demo) == Link(Junction); links::points_at(.., ~/.agents/skills/demo)
}
#[cfg(windows)] #[test] fn push_mcp_is_still_held_on_windows() { /* Err displays WINDOWS_NOT_READY; ~/.claude.json not created */ }
// reconciler_tests.rs (Windows)
#[cfg(windows)] #[tokio::test] async fn windows_runs_skill_events_and_holds_mcp_events() {
    // SCENERY_INSECURE_UNSIGNED=1 (debug-only seam, trust::INSECURE_UNSIGNED_ENV); mockito artifact for skill "demo";
    // Install(demo): ~/.agents/skills/demo exists, PATCH {"state":"installed"}; InstallMcp(x): no ~/.claude.json,
    // no PATCH for x, the mcp_installations row is not marked done; Revoke(demo): junction and folder gone (proof: marker row + sidecar)
}
#[cfg(windows)] #[tokio::test] async fn a_skill_with_a_reserved_name_is_reported_failed_with_its_path() {
    // artifact holding docs/aux.md: nothing written; PATCH body state "failed", error_message contains "docs/aux.md" and no "Users"
}
// platform.rs tests
#[cfg(windows)] #[test] fn new_gates_refuse_on_windows() {
    assert!(require_client_config_ready("t").is_err());
    assert!(require_package_ready("t").unwrap_err().to_string().contains(WINDOWS_NOT_READY));
    assert_eq!(not_offered_on_windows("local").unwrap_err().to_string(), NOT_OFFERED_ON_WINDOWS);
}
```

  Un-gate, by the rule "its code path is lifted now", the home-faking, link and separator gates in `pusher_tests.rs`, `pusher_replaced_tests.rs` (and its `pusher.rs:2290` module gate), `reconciler_tests.rs`, `reconciler.rs`, `drift_tests.rs`, `drift.rs`, `discoveries_upload_tests.rs`, `discoveries.rs`, `auto_manage_tests.rs`, `auto_manage.rs`, `tracked_tests.rs`, `tracked.rs`, `put_back_tests.rs`, `put_back.rs`, `local_edits_tests.rs`, `local_edits.rs`, `skill_merge_tests.rs`, `skill_merge.rs`, `builtin_tests.rs`, `builtin.rs`, `takeover_tests.rs`, `takeover.rs`, `authoring.rs`, `authoring_tests.rs`, `revoked_reappear.rs`, `local/handover_tests.rs`, `local/handover.rs`, `mod.rs`, `lib.rs`, `signed_in_setup_tests.rs`, `uninstall_hook_tests.rs`, `revoke_reconciler_tests.rs`, `revoke_redelivery_tests.rs`, `revocation_scope_tests.rs`, `unpaired_tests.rs`, `discoveries_wiring_tests.rs`. A test whose body writes a client config keeps its gate re-labelled `// Windows: writes a client config, held until the Clients plan (Clients plan).`; list every re-label in the report.
- [ ] **Step 2: Run to verify they fail.** `scripts/win-check.sh run -- cargo test -p scenery-core -p scenery-daemon --lib -- push_skill_links push_mcp_is_still windows_runs_skill reserved_name new_gates --test-threads=1`. Expected: FAIL (the pusher and reconciler hold everything).
- [ ] **Step 3: Implement** the table.
- [ ] **Step 4: Run to verify they pass.** Same command; `scripts/win-check.sh run -- cargo test -p scenery-daemon --lib -- case_collision differing_only_by_case --test-threads=1` (Task 23's tests, now live on Windows); `scripts/win-check.sh test`; macOS `cargo test --workspace -- --test-threads=1`. Expected: PASS.
- [ ] **Step 5: Commit.** `windows: the daemon delivers, drifts and revokes skills; client configs stay held for the Clients plan`

---

### Task 25: The MCP tools

**Files:**
- Modify: `crates/scenery-mcp/src/tools.rs` (`:851`), `crates/scenery-mcp/src/authoring_tools.rs` (`:156`), `authoring_tools_tests.rs` (15 gated tests)
- Test: `crates/scenery-mcp/src/tools_tests.rs` (or the tools test module that exists beside `tools.rs`), `authoring_tools_tests.rs`

**Interfaces:**
- Produces: `scenery_install`, `scenery_uninstall` and `scenery_update` are lifted; `scenery_mcp_install` and `scenery_mcp_uninstall` start with `require_client_config_ready`; the authoring tools (`scenery_create_skill`, `scenery_check_skill`, `scenery_share_skill`) are lifted.

- [ ] **Step 1: Write the failing tests.**

```rust
#[cfg(windows)] #[test] fn skill_tools_run_and_mcp_tools_stay_held() {
    // tools/call scenery_mcp_install answers an error holding WINDOWS_NOT_READY; scenery_install does not
}
```

  Un-gate the 15 `authoring_tools_tests.rs` tests gated "held until masking lands": `check_previews_the_scan_and_stores_nothing`, the helpers `ok_preview`, `ok_upload`, `publish_path`, `step_one`, `share_is_two_steps_and_the_token_is_single_use`, `a_changed_tree_or_a_different_name_refuses_the_token_and_spends_it`, `a_token_cannot_be_used_for_another_skill`, `name_clash_is_reported_with_suggestions_and_mints_no_token`, `a_branch_of_a_catalog_skill_gets_the_coming_soon_block`, `a_publish_time_name_clash_asks_for_another_name`, `it_review_is_surfaced_in_the_preview_and_the_result`, `share_needs_secrets_clean_a_registered_skill_a_login_and_a_passing_scan`, `an_old_runner_refusal_says_to_upgrade`, `a_successful_upload_moves_the_recorded_tree_hash_forward`.
- [ ] **Step 2: Run to verify they fail.** `scripts/win-check.sh run -- cargo test -p scenery-mcp --lib -- skill_tools_run authoring --test-threads=1`. Expected: FAIL (the tools answer `WINDOWS_NOT_READY`).
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to verify they pass.** Same command; macOS `cargo test -p scenery-mcp`. Expected: PASS.
- [ ] **Step 5: Commit.** `windows: skill and authoring MCP tools run; MCP install tools stay held`

---

### Task 26: The CLI

**Files:**
- Modify: `crates/scenery-cli/src/main.rs` (the wrapper `:981`, its 9 calls at `:1046`, `:1107`, `:1119`, `:1161`, `:1205`, `:1248`, `:1284`, `:1299`, `:5628`, Task 2's 4 calls, `scan`'s `require_unix_for_now` at `:990`, the `sync compare` and `sync attention` arms), `local.rs:132`, `market.rs:152`, `uninstall.rs:174`, `crates/scenery-core/src/platform.rs` (delete `require_client_files_ready` and `first_client_files_hold` once no call is left)
- Test: `crates/scenery-cli/tests/windows_not_ready.rs`

**Interfaces:**
- Produces, command by command:

| Command | Windows after Plan 3 |
|---|---|
| `skill install` (and `--link`), `skill uninstall`, `skill update`, `skill merge --apply`, `skill import`, `skill init`, `skill convert`, `plugin import` | run |
| `mcp setup`, `mcp remove`, `plugin uninstall`, `migrate rollback` | `require_client_config_ready` (Plan 4) |
| `uninstall` | `require_package_ready` (Plan 5) |
| `local *` (every subcommand, read-only ones included), `market *`, `sync choose` (`--keep` and `--use`), `sync compare`, `sync attention`, `scan` | `not_offered_on_windows` (owner answer 4; design non-goals) |
| `inventory`, `status`, `doctor`, `sync now`, `sync status`, `auth *`, `daemon run`/`restart` | unchanged |

- Produces: the `main.rs:981` wrapper is renamed `require_client_config_ready` and calls the platform function of that name; `require_client_files_ready` no longer exists anywhere.

- [ ] **Step 1: Write the failing tests** (rewrite `windows_not_ready.rs`; `assert_refused` gains a `message` argument and its child gets `SCENERY_TEST_HOME` set to the temp home, so a lifted command never sees the real profile):
  - `skill_commands_that_write_client_folders_refuse` becomes `skill_commands_run_in_the_test_home`: `skill install some-skill` against `SCENERY_REGISTRY_URL=http://127.0.0.1:9` exits non-zero with a connection error, not `WINDOWS_NOT_READY`, and the real profile snapshot is unchanged.
  - `authoring_commands_that_write_folders_refuse` (Task 2) becomes `skill_init_writes_only_its_output_dir`: `skill init demo --output-dir <tmp>/out` exits 0, `<tmp>/out/demo/SKILL.md` exists, the home holds only `.claude`.
  - `mcp_client_config_commands_refuse`, `plugin_uninstall_refuses`, `migrate_rollback_refuses` keep `WINDOWS_NOT_READY`; `whole_product_uninstall_refuses` keeps it too (now through `require_package_ready`).
  - New `free_mode_and_mac_app_commands_are_not_offered`: every `local` and `market` case of today's two tests plus `local archive --json`, `local compare skill:shared:x`, `market list --json`, `sync choose --keep x`, `sync choose --use x`, `sync compare x`, `sync attention --json`, `scan --once` exit 1 with `NOT_OFFERED_ON_WINDOWS` and create nothing.
  - `read_only_commands_still_run` keeps only `status --json`, `inventory --json`, `sync status --json`.
- [ ] **Step 2: Run to verify they fail.** `scripts/win-check.sh run -- cargo test -p scenery-cli --test windows_not_ready -- --test-threads=1`. Expected: FAIL.
- [ ] **Step 3: Implement** the table.
- [ ] **Step 4: Run to verify they pass.** Same command; `scripts/win-check.sh test`; macOS `cargo test -p scenery-cli`. Expected: PASS; `grep -rn "require_client_files_ready" crates` prints nothing.
- [ ] **Step 5: Commit.** `windows: the CLI runs skill commands; config commands wait for Clients, uninstall for Package, free mode is not offered`

---

### Task 27: A revoke recorded while the gate was closed, and the signed-in daemon end to end

**Files:**
- Modify: `crates/scenery-cli/tests/windows_daemon.rs` (rewrite `signed_in_daemon_does_no_client_file_work` `:327`; the `dirs_home` helper `:496` stays for the real-profile check), `crates/scenery-daemon/src/sync/revoke_sweep_tests.rs` (its 9 gates), `revoke_sweep_windows_tests.rs`

**Interfaces:**
- Consumes: Tasks 3, 17, 24; Plan 2's `Harness`.
- Produces: no new product code unless a test fails; any fix lands in the module it names.

- [ ] **Step 1: Write the failing tests.**

```rust
// windows_daemon.rs
#[test] fn signed_in_daemon_delivers_a_skill_and_holds_mcp() {
    // Harness + SCENERY_TEST_HOME=<tmp home> + SCENERY_INSECURE_UNSIGNED=1; a PAT and a mockito backend whose
    // snapshot wants one skill and one MCP server. Within 30 s: <home>/.claude/skills/<slug> is a junction to
    // <home>/.agents/skills/<slug>; the mock saw PATCH /api/installations/<id> {"state":"installed"};
    // <home>/.claude.json does not exist; the log holds the config hold; the real profile snapshot is unchanged.
}
#[test] fn a_revoke_recorded_while_the_gate_was_closed_is_applied_when_it_opens() {
    // Seed the test data folder's state.db and home as a Plan 2 build left them: an installed skill with its marker row
    // and sidecar, a junction at .claude/skills/<slug>, and an artifact_revocations row for it with no applied record.
    // Start the daemon against a mock whose snapshot carries the revocation. Within 30 s the junction and
    // ~/.agents/skills/<slug> are gone (proof: marker row + sidecar), a backup exists, and the sweep records it applied.
}
// revoke_sweep_windows_tests.rs
#[test] fn scenerys_own_junctions_keep_the_digest_steady() {
    // HomeOverride; .claude/skills/x a junction made with links::create_dir_link to .agents/skills/x;
    // two world digests are equal; editing .agents/skills/x/SKILL.md changes the digest
}
```

  Un-gate `revoke_sweep_tests.rs` for real: the 6 home-faking gates use `HomeOverride`; the 2 tests run by their twins in `revoke_sweep_windows_tests.rs` lose the twins (the originals now run on Windows) or keep them with the twin re-labelled, whichever leaves one copy; the `dispatch_event` test runs now that the reconciler is lifted, its Linux-only heap check staying `cfg(target_os = "linux")`.
- [ ] **Step 2: Run to verify they fail.** `scripts/win-check.sh run -- cargo test -p scenery-cli --test windows_daemon -- --test-threads=1` and `scripts/win-check.sh run -- cargo test -p scenery-daemon --lib revoke_sweep -- --test-threads=1`. Expected: the new tests FAIL until any defect they expose is fixed (for example a sweep that records the revoke applied before the folder is gone).
- [ ] **Step 3: Implement** whatever the failures name.
- [ ] **Step 4: Run to verify they pass.** Same commands. Expected: PASS.
- [ ] **Step 5: Commit.** `windows: a revoke recorded under the gate is applied when it opens; signed-in delivery end to end`

---

### Task 28: The last "(Files plan)" gates

**Files:**
- Modify: every file `grep -rln "(Files plan)" crates` still lists

**Interfaces:**
- Produces: each remaining gate is un-gated (its code path is lifted), or re-labelled with its true owner:

| Module or test file | Label |
|---|---|
| `managed_paths/local/*` (except `handover*`), `market*`, `local.rs`, `local_compare.rs`, `uninstall_free.rs`, `market_tests.rs` | `// Windows: free local mode is not offered on Windows (design non-goal).` |
| `sync_choose.rs`, `sync_use.rs` (CLI and daemon), `sync_compare.rs`, `sync_attention.rs` | `// Windows: a Mac app command, not offered on Windows (tray design).` |
| `scan/{mod,upload,login}.rs`, `managed_paths/scan_collect*` | `// Windows: the runnerless scan is not offered on Windows (design non-goal).` |
| `install/macos.rs` | `// Windows: macOS only.` |
| `plugin_reconciler_tests`, `plugin_marketplace*`, `plugin_verify.rs`, `local/device_remove_plugin_tests`, `signed_mcp_tests`, `scenery-mcp/src/{setup,wire}.rs`, `migrator*`, `inventory_plugins_tests`, `mcp_http*` | `(Clients plan)` with the config file it writes |
| `scenery-cli/src/uninstall.rs` tests | `(Package plan)` |
| `inventory_tests`, `inventory.rs`, `mcp_discovery.rs`, `paths.rs`, `path_mask_tests.rs` mixed-separator, `name_collision_tests`, `safe_path.rs`, `basic_check_tests`, `scenery-agent` and `scenery-ipc` separator gates | un-gated with `rel_slash` or the masked `/` form where the assertion is about uploads; otherwise re-labelled with the exact separator reason and `(design section 7)` when the `\` output is correct on Windows |

- [ ] **Step 1: List.** `grep -rn "(Files plan)" crates --include='*.rs' | wc -l` and record the count and each file in the report.
- [ ] **Step 2: Apply the table**; run each un-gated test on the box.
- [ ] **Step 3: Run to verify.** `scripts/win-check.sh test`; `scripts/win-check.sh clippy`; macOS `cargo test --workspace -- --test-threads=1`. Expected: PASS; `grep -rn "(Files plan)" crates` prints nothing.
- [ ] **Step 4: Commit.** `windows: every Files-plan gate is lifted or names its real owner`

---

### Task 29: Build box: a standard test user that logs on by itself (scenery-backend repo)

**Files (in `../scenery-backend`):**
- Modify: `infra/windows-testbox.yaml`

**Interfaces:**
- Produces: parameter `TestUserName` (default `scntest`). User data gains `<persist>true</persist>`, so EC2Launch runs it at every boot. The existing one-time setup is wrapped in `if (-not (Test-Path C:\scenery-setup.done)) { ... }` and is unchanged inside. A new block runs when `C:\scenery-autologon.done` is absent:
  - creates the local user `TestUserName`, member of `Users` only, `PasswordNeverExpires`, with a 32-character password generated in memory from `System.Security.Cryptography.RandomNumberGenerator`;
  - stores that password only as the LSA secret `DefaultPassword` (`LsaStorePrivateData` through `Add-Type` P/Invoke), sets `HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon` `AutoAdminLogon=1`, `DefaultUserName`, `DefaultDomainName=.`, and removes any registry value named `DefaultPassword`; the transcript is stopped around this step and nothing holding the password is written to output;
  - creates `C:\scenery-session\` (Administrators full control, the test user read and execute) holding `run.ps1` (runs `C:\scenery-session\job.ps1`, writes all output to `C:\scenery-session\out\job.log` and the exit code to `out\done`) and `out\` (the test user modify), and `secret\` (the test user full control, Administrators full control, nothing inherited);
  - registers the scheduled task `ScenerySession` whose principal is the test user with logon type Interactive (no stored password), action `powershell.exe -NoProfile -ExecutionPolicy Bypass -File C:\scenery-session\run.ps1`;
  - writes `C:\scenery-autologon.done` and restarts once.
  Defender real-time protection stays on; no exclusion is added for the test user's profile.
- Produces: the header comment documents the block, that a UserData change stops and starts the existing instance (CloudFormation "some interruptions") without replacing it, and that no password is in the template, user data, registry or git.

- [ ] **Step 1: Validate.** `cfn-lint infra/windows-testbox.yaml` and `aws cloudformation validate-template --template-body file://infra/windows-testbox.yaml`. Expected: no errors. `grep -in "password" infra/windows-testbox.yaml` shows only the generation, the LSA call, the registry clean-up and comments: no literal value.
- [ ] **Step 2: Deploy (the owner approves the stack update).** `aws cloudformation deploy --stack-name scenery-wintest --template-file infra/windows-testbox.yaml --parameter-overrides OwnerCidr=<owner ip>/32`, with the stack stopped box started by `./devbox.sh start win` afterwards.
- [ ] **Step 3: Verify on the box.** Over SSH: `Test-Path C:\scenery-autologon.done` is `True`; `query user` lists `scntest` with state `Active` on the console; `Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon' -Name DefaultPassword -ErrorAction SilentlyContinue` prints nothing; `Get-ScheduledTask ScenerySession` exists; after a second `./devbox.sh stop win` and `start win`, `scntest` is logged on again and `C:\scenery-setup.log` shows the setup skipped. Then `./devbox.sh stop win`.
- [ ] **Step 4: Commit.** `infra: Windows test box logs a standard test user on by itself`

---

### Task 30: Run a command in the test user's desktop session

**Files:**
- Create: `scripts/win-session.sh`, `scripts/test_win_session.sh`

**Interfaces:**
- Produces: `scripts/win-session.sh run [--timeout <s>] -- <PowerShell command>`: host from `SCENERY_WIN_HOST` or the `scenery-wintest` tag (as `win-check.sh`); writes the command to `C:\scenery-session\job.ps1`, clears `out\`, runs `Start-ScheduledTask ScenerySession`, waits up to `--timeout` (default 600) for `out\done`, prints `out\job.log`, exits with the job's exit code (124 on timeout). `scripts/win-session.sh pair`: reads a pairing code on the Mac with `read -s`, sends it over SSH stdin into `C:\scenery-session\secret\code`, and runs a job that sets `SCN_PAIR_CODE` from that file, deletes the file, then runs `scenery.exe auth pair --registry-url https://dev.scenery.dev`; the code never appears in an argument list, a log or the job file.
- Produces: `scripts/test_win_session.sh` runs the script against a fake `ssh` first on `PATH` that records every argument and stdin: asserts the job text is sent, the exit code is passed through, a timeout gives 124, and the pairing code appears only on stdin.

- [ ] **Step 1: Write the failing test.** `scripts/test_win_session.sh`. Expected: FAIL (script missing).
- [ ] **Step 2: Implement.**
- [ ] **Step 3: Run to verify.** `scripts/test_win_session.sh` passes; with the box started, `scripts/win-session.sh run -- 'whoami; [Environment]::UserInteractive'` prints `<box>\scntest` and `True`.
- [ ] **Step 4: Commit.** `scripts: run checks in the Windows test user's desktop session`

---

### Task 31: Box acceptance, budgets and docs

**Files:**
- Modify: `CLAUDE.md` (runner): the "Windows daemon (Windows plan 2)" paragraph "What a signed-in Windows runner does" is rewritten for Plan 3, and a new section "Windows files (Windows plan 3)" covers `SCENERY_TEST_HOME` and `HomeOverride`, `path_key`, junctions and Copy mode, `fs_retry` and the clippy rules, the `exec_bits` table, the mask context and the upload guard (cut and log), the case rule, the refused commands and which plan lifts each remaining hold, and `scripts/win-session.sh`

Needs the build box, and the owner at the Mac for two things: a pairing code from the dev portal (My Devices) and one revoke in the dev portal.

- [ ] **Step 1: Box, no person.** `cd ../scenery-backend && ./devbox.sh start win`, then `scripts/win-check.sh clippy && scripts/win-check.sh test && scripts/win-check.sh run -- cargo test -p scenery-cli --test windows_daemon --test windows_not_ready --locked -- --test-threads=1 && scripts/win-check.sh run -- cargo test -p scenery-core --test tree_hash_golden --locked`. Expected: all exit 0.
- [ ] **Step 2: Prepare the test user's session.** `scripts/win-check.sh run -- cargo build --release --locked`; copy `C:\scenery-build\target\release\scenery.exe` to `C:\Users\scntest\scenery-test\` (outside every Defender exclusion) and grant `scntest` read and execute. `scripts/win-session.sh run -- '<reset>'` where `<reset>` removes `$HOME\.claude`, `$HOME\.agents`, `$env:LOCALAPPDATA\Scenery` and `$HOME\.claude.json`, then creates 20 fixture skills `budget-01` to `budget-20` (a `SKILL.md` and four small files each; ten in `.agents\skills`, ten in `.claude\skills`). Start dev (`./devbox.sh start`).
- [ ] **Step 3: Sign in and start.** The owner runs `scripts/win-session.sh pair` and types a pairing code from the dev portal. Expected: exit 0. Then `scripts/win-session.sh run -- '$env:SCENERY_REGISTRY_URL="https://dev.scenery.dev"; Start-Process -WindowStyle Hidden C:\Users\scntest\scenery-test\scenery.exe "daemon run --foreground"'`; after a minute `scripts/win-session.sh run -- 'C:\Users\scntest\scenery-test\scenery.exe status --json'` shows `sign_in: "ok"`, `daemon_running: true` and a `last_sync`. No `SCENERY_ALLOW_*` variable is set (session 1, standard user). `(Get-MpComputerStatus).RealTimeProtectionEnabled` is `True`.
- [ ] **Step 4: Owner revokes one skill.** When the dev portal lists `budget-07` as the user's own skill, the owner revokes it there. Expected within two minutes: `~\.agents\skills\budget-07` and its junction are gone; `doctor --json`'s kill switch row is not "not checked yet".
- [ ] **Step 5: Measure.** Five and fifteen minutes after Step 4, read the daemon's `WorkingSet64` and `CPU` through `win-session.sh run`. Expected: working set under 50 MB at both reads, CPU delta under 0.6 s over the ten minutes. Then 8 concurrent `mcp serve` shims sending `tools/list` for 60 s: daemon peak under 100 MB; one shim's working set recorded against 8 MB (the shim is already 10.8 MB on macOS, an owner flag since Plan 1). `Select-String -Path $env:LOCALAPPDATA\Scenery\logs\* -Pattern "removed by Scenery"` finds nothing (no cut was needed), and `-Pattern "scntest"` matches only local paths, never a logged upload body. A number over budget stops the plan: it is a release gate. Record the numbers on the `WINDOWS P3` card and in the report.
- [ ] **Step 6: Clean up.** `scenery.exe auth logout --json`, stop the daemon (`Stop-Process`), run `<reset>` again without the fixtures, `./devbox.sh stop win` (`./devbox.sh status win` prints `stopped`). Leave dev running only if Task 32 follows at once.
- [ ] **Step 7: Docs.** Update `CLAUDE.md` as listed.
- [ ] **Step 8: Commit.** `docs: Windows files (plan 3)`

---

### Task 32: Owner at the VM (standard user, desktop session)

All steps on `scenerywin` in the desktop session of a standard (non-administrator) account, Developer Mode off. If the VM has no such account, the owner first makes one from the `Scenery` administrator account (`net user scnvm * /add`, typing the password), signs in to it, and installs Claude Code there. Dev is started (`./devbox.sh start` in `../scenery-backend`), and the release `scenery.exe` from Task 31 is copied to `%USERPROFILE%\scenery-test\`. In every terminal: `set SCENERY_REGISTRY_URL=https://dev.scenery.dev`. Stop dev afterwards.

- [ ] **Step 1: Junction by Scenery.** `scenery.exe daemon run --foreground`; in a second terminal `scenery.exe auth login`. In the dev portal, enable one catalog skill for this device. Within a minute `dir %USERPROFILE%\.claude\skills` shows it as `<JUNCTION>`; Claude Code lists the skill and uses it.
- [ ] **Step 2: Masked in the portal.** For this device and for Task 31's box device: discoveries and installations show `~/.agents/skills/<slug>` and `~/.claude/skills/<slug>`; nothing in the portal shows the account name, `C:\Users` or the computer name except the device label (which reads `unknown` until Plan 4).
- [ ] **Step 3: Held file.** Open the skill's `SKILL.md` in Notepad and publish a new version in the portal: the update lands. Then hold the file without delete sharing (`powershell -c "$f=[IO.File]::Open('<path>','Open','Read','None'); Start-Sleep 20"`) and publish again: the update fails within a tick, the portal shows an error naming the file (masked), and the next tick after the hold ends installs it.
- [ ] **Step 4: Revoke with an inner junction.** Make `%USERPROFILE%\Documents\keep` with a file in it, then `mklink /J "%USERPROFILE%\.agents\skills\<slug>\docs" "%USERPROFILE%\Documents\keep"`. Revoke the skill in the portal: the junction in `.claude\skills` and `.agents\skills\<slug>` go (proof: marker row and sidecar); `Documents\keep` still holds its file.
- [ ] **Step 5: Online-only file.** If OneDrive is signed in: make `%USERPROFILE%\.agents` absent, then `mklink /J "%USERPROFILE%\.agents" "%OneDrive%\agents-test"` (a pointed-to `.agents`, owner answer 2), enable a catalog skill, wait for it, set one of its files to "Free up space" in Explorer, then revoke it. Expected: no crash; the daemon log names the file as not read; the whole folder is in `%LOCALAPPDATA%\Scenery\restore-backups\<ts>\reparse-held\<slug>`; the OneDrive file is still listed online. If OneDrive is not available, record "online-only file: not tested" on the card.
- [ ] **Step 6: Record** each result (pass, or fail with the exact text) in the task report and on the `WINDOWS P3` card, then move the card to Done.

A catalog skill holding a file symlink is not exercised here: the pack and publish path refuses links, so no such catalog skill can exist; the copy fallback for file links is covered by Task 19's tests with `SCENERY_TEST_NO_FILE_LINKS`.

---

## What this plan does not do

- No client config writes on Windows: MCP entries in `~/.claude.json` or any other client file, the HTTP + OAuth entry, the wire loop, `mcp setup`/`remove`, plugins, `migrate rollback`, the Cursor, Claude Desktop, Antigravity and VS Code paths, the `claude` probe and the command resolver (Plan 4, held by `require_client_config_ready`). Antigravity through a junction, the Windows hostname and machine identity sources, and Windows client roots for the revoke sweep are Plan 4's.
- No `scenery uninstall`, Credential Manager clean-up, MSI or supervisor (Plan 5; `uninstall` held by `require_package_ready`).
- No free local mode and no Mac-app commands on Windows (`local`, `market`, `sync choose`, `sync compare`, `sync attention`) and no runnerless scan: refused for good with `NOT_OFFERED_ON_WINDOWS`.
- No change to device registration's `hostname` field: it is the device label (owner answer 1), `unknown` on Windows until Plan 4.
- No migration of any Windows layout (no users), no Windows 10 run, no Windows on ARM build.
