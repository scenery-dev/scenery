# `scenery local` Commands (Free Mode) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** One-shot commands `scenery local manage | disable | enable | remove | restore` let one person manage their own skills (and turn Claude Code plugins off and on) with no daemon, no sign-in and no network, and put everything back on request.

**Architecture:** Free mode uses the runner's own `state.db`, created on the first `manage`. A new `managed_paths::local` module in `scenery-daemon` does the file work with the existing crash-safe conversion, link, marker and restore-journal code; a new `local_items` table records what free mode did. `scenery-cli` adds the `local` subcommand, a "runner presence" test that replaces "does `state.db` exist", and a free-mode path through `scenery uninstall`.

**Tech Stack:** Rust workspace (`scenery-core`, `scenery-daemon`, `scenery-cli`), rusqlite, serde_json, existing `safe_copy` / `atomic_file` / `restore_journal`.

**Spec:** `/Users/shadowduck/code/scenery/context/2026-12-01-free-local-app-design.md` (sections "What 'managed' means in free mode", "Local state", "Runner commands", "After the scan: the user decides"). Read it.

**This is plan 2 of 5** (board card "FREE 2"). Plan 1 (`scenery inventory`, done) is the read side. Plan 3 covers hand-over to sync and changes `scenery scan`'s runner test. Nothing here is released on its own.

## Global Constraints

- **No daemon, no agent, no network, no keychain.** No `scenery local` command installs or starts anything, opens a connection or reads a secret. `AppState::bootstrap()` is allowed (it touches the keychain only for existing `auth_tokens` rows, which free mode never has).
- **No outside dependency on the host.** Only what stock macOS ships. No shelling out to any program.
- **Nothing before consent.** Only `manage`, `disable`, `enable`, `remove` and `restore` write. `inventory` still writes nothing. `state.db` first appears on the first successful `manage` or plugin `disable`.
- **Back up before every change.** No original file is moved, replaced or deleted before a complete backup of it exists under `restore-backups/` with a restore-journal entry.
- **Lossless.** Managing a skill keeps every file in it: dot-files, `.git`, `node_modules`, secret-named files, exec bits, and symlinks inside the tree (kept as symlinks, never followed). Free mode uploads nothing, so nothing is filtered.
- **Real symlinks only.** If the Claude Code link cannot be made as a symlink (`LinkMode::Copy`), that item fails and is rolled back.
- **Per item.** Every command reports one result per item; one item's failure never undoes another's success.
- **Free mode only.** When a full runner is present, `manage`, `disable` (skills), `remove` and `restore` refuse; `enable` still works. Plugin on/off works in both.
- **MCP is never touched.** Any `mcp:` id is refused with result `paid_only`.
- **Protected plugins** (Claude Code marketplace `claude-plugins-official`) are refused with result `protected`. Plugins of other clients are refused with result `unsupported` in this plan.
- **Daemon behavior unchanged**, except the one marker change named in Task 2 (a `local_managed` row is treated like an `auto_managed` one when its owner edits it).
- **Origin value:** `local_managed`. **JSON contract:** every payload carries `"schema": 1`.
- **Conventions.** Tests touching `HOME`/env hold `managed_paths::ENV_MUTEX` (daemon) or `crate::HOME_ENV_LOCK` (cli). clippy and fmt clean. Commit to `main` or the worktree branch, no Claude trailers, no commits weekdays 9am-5pm ET. No version bump.

## Review Focus

1. Crash, kill or full disk in the middle of `manage`: the original is intact or the new copy is complete, never a mixture, and the next `scenery local` command recovers. (Task 3: `interrupted_manage_recovers_on_next_command`.)
2. A different, unmanaged skill already sits at `~/.agents/skills/<slug>` when the user manages `~/.claude/skills/<slug>`: nothing is overwritten; result `conflict`. (Task 3: `name_clash_with_different_content_is_a_conflict`.)
3. Claude Code rewrites `settings.json` while a plugin is being turned off: no key written by the client is lost. (Task 5: `concurrent_settings_change_is_not_lost`.)
4. The user recreated something at the original path after managing (reinstalled the skill into `~/.claude/skills/<slug>`): `restore` does not overwrite it; Scenery's copy is put beside it as `<slug>.scenery-restored` and reported. (Task 6: `restore_never_overwrites_a_recreated_original`.)
5. `~/.claude` and `~/.agents` on different volumes (rename fails with `EXDEV`): manage still works by copy-then-remove, with the same backup-first rule. (Task 3: `cross_device_move_falls_back_to_copy`, using an injected rename function.)

---

### Task 1: Runner presence

**Files:**
- Create: `crates/scenery-cli/src/install/presence.rs` (+ `presence_tests.rs`)
- Modify: `crates/scenery-cli/src/install/mod.rs` (declare, re-export), `install/macos.rs` (make `plist_path` and the brew plist lookup reachable as `pub(super)`)

**Interfaces:**
- Produces:

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunnerPresence { None, FreeMode, FullRunner }

/// FullRunner: any Scenery agent is installed (pkg plist
/// `/Library/LaunchAgents/dev.scenery.agent.plist`, user plist
/// `~/Library/LaunchAgents/com.scenery.agent.plist`, a brew service plist, or
/// the Linux systemd unit), or `state.db` has at least one `auth_tokens` row.
/// FreeMode: `state.db` exists and none of the above. None: no `state.db`.
pub fn detect(root_dir: &Path, home: &Path) -> RunnerPresence;
```

- `state.db` is opened read-only with a 100 ms busy timeout; if it cannot be read, an existing file counts as `FullRunner` (the safe answer: free-mode writes refuse).

- [ ] **Step 1: Failing tests**: `no_state_db_is_none`; `state_db_without_session_or_agent_is_free_mode`; `auth_tokens_row_is_full_runner`; `user_plist_is_full_runner`; `brew_plist_is_full_runner`; `unreadable_state_db_is_full_runner`; `detect_writes_nothing` (directory listing with sizes and mtimes identical before and after). The pkg plist path is absolute, so `detect` takes the system plist path through a private `detect_in(root, home, system_plist: &Path)` that the tests call.
- [ ] **Step 2: Run** `cargo test -p scenery-cli presence`. Expected: FAIL to compile.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the tests. Expected: PASS.
- [ ] **Step 5: Commit**: `cli: runner presence (none / free mode / full runner)`.

### Task 2: Free-mode state

**Files:**
- Modify: `crates/scenery-core/src/state.rs` (`apply_schema`: new table), `crates/scenery-daemon/src/managed_paths/marker.rs` (`ORIGIN_LOCAL_MANAGED`, `EditedOwn` rule)
- Create: `crates/scenery-core/src/local_state.rs` (+ `local_state_tests.rs`); `pub mod local_state;` in `lib.rs`

**Interfaces:**
- Produces:

```sql
CREATE TABLE IF NOT EXISTS local_items (
  id TEXT PRIMARY KEY,          -- inventory id, e.g. "skill:shared:notes"
  kind TEXT NOT NULL,           -- "skill" | "plugin"
  slug TEXT NOT NULL,
  state TEXT NOT NULL,          -- "managed" | "disabled" | "removed" | "off"
  canonical_path TEXT,          -- skills: ~/.agents/skills/<slug> (absolute)
  original_paths TEXT NOT NULL, -- JSON array of absolute paths the item had before Scenery
  prev_value TEXT,              -- plugins: JSON of the previous enabledPlugins value, or "absent"
  changed_at TEXT NOT NULL
);
```

```rust
pub struct LocalItem { pub id: String, pub kind: String, pub slug: String, pub state: String,
    pub canonical_path: Option<String>, pub original_paths: Vec<String>,
    pub prev_value: Option<String>, pub changed_at: String }
pub fn upsert(conn: &Connection, item: &LocalItem) -> Result<()>;
pub fn get(conn: &Connection, id: &str) -> Result<Option<LocalItem>>;
pub fn list(conn: &Connection) -> Result<Vec<LocalItem>>;
pub fn delete(conn: &Connection, id: &str) -> Result<()>;
```

- `marker.rs`: `pub const ORIGIN_LOCAL_MANAGED: &str = "local_managed";` and `DbOwnership::EditedOwn` is returned for origin `local_managed` exactly as for `auto_managed`.

- [ ] **Step 1: Failing tests**: `local_state` round-trips (`upsert` twice updates; `list` order by id; `delete`); `schema_applies_to_an_existing_db` (a DB created by the previous schema gains the table without losing rows); in `marker` tests, `edited_local_managed_skill_is_edited_own` and `edited_auto_managed_skill_is_still_edited_own`.
- [ ] **Step 2: Run** `cargo test -p scenery-core local_state` and `cargo test -p scenery-daemon marker`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** those plus `cargo test -p scenery-daemon managed_paths`. Expected: PASS.
- [ ] **Step 5: Commit**: `core: free-mode local_items table and local_managed origin`.

### Task 3: Manage a skill

**Files:**
- Create: `crates/scenery-daemon/src/managed_paths/local.rs` (+ `local_tests.rs`)
- Modify: `managed_paths/mod.rs` (`pub mod local;`), `conversion.rs` only if a `pub(crate)` item needs a small additive hook (say what and why in the report)

**Interfaces:**
- Consumes: `conversion::{Conversion, recover_interrupted}`, `links::{link_dir, LinkMode}`, `marker::{insert_db_marker, set_marker_provenance, write_file_marker_with, Provenance, ORIGIN_LOCAL_MANAGED}`, `RestoreJournal`, `scenery_core::{skill_tree::survey, safe_copy, local_state}`.
- Produces:

```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalOutcome { Managed, Disabled, Enabled, Removed, Off, On, Restored,
    Changed, Conflict, Refused, Protected, PaidOnly, Unsupported, NotFound, Failed }

#[derive(Debug, Clone, Serialize)]
pub struct LocalResult { pub id: String, pub result: LocalOutcome, pub message: String,
    pub candidates: Vec<String> /* ids, for Conflict */ }

pub struct SkillSource { pub id: String, pub path: PathBuf, pub expected_hash: Option<String> }

/// All sources share one slug. `keep` names the source whose content wins when they differ.
pub fn manage_skill(state: &AppState, home: &Path, slug: &str, sources: &[SkillSource],
    keep: Option<&str>) -> Vec<LocalResult>;
```

Behavior of `manage_skill`, in order:
1. `recover_interrupted(state)` first.
2. For each source, `survey(path).tree_hash` must equal `expected_hash` when one is given; else that source's result is `Changed` and the whole slug is left untouched.
3. If sources differ in tree hash and `keep` is not one of them: every source gets `Conflict` with `candidates` = all source ids. If `~/.agents/skills/<slug>` exists, is not among the sources and is not already Scenery's: `Conflict`.
4. Back up every source that will move or be replaced (journal `FileDelete` / `Adopted`, the same entry shape `takeover::back_up_before_delete_to` writes), recording each backup before the next step.
5. Put the winning tree at `~/.agents/skills/<slug>` using the conversion protocol (intent file, staging beside the target, same-filesystem renames; copy-then-remove when rename returns `EXDEV`). The tree is copied whole (see "Lossless").
6. Insert the marker row and sidecar with origin `local_managed`, `tree_hash` and `hash_version = 2`; commit the conversion.
7. Remove the other source directories (already backed up) and make `~/.claude/skills/<slug>` a symlink to the canonical directory. `LinkMode::Copy` → roll everything for this slug back, result `Failed`.
8. `local_state::upsert` with state `managed`, `canonical_path`, and `original_paths` = every source path.
A source already managed (`Verified` / `EditedOwn`) returns `Managed` with message "already managed" and changes nothing.

- [ ] **Step 1: Failing tests** (fixture HOME + `AppState::bootstrap_in`):
  - `manage_shared_skill_in_place`: `~/.agents/skills/a` → still byte-identical, marker row origin `local_managed`, `~/.claude/skills/a` is a symlink, backup exists, journal has one `Adopted` entry, `local_items` row `managed`.
  - `manage_claude_only_skill_moves_and_links`: real dir `~/.claude/skills/b` → canonical at `~/.agents/skills/b`, link left behind.
  - `tree_is_lossless`: source with `.git/HEAD`, `.env`, `node_modules/x/y.js`, an exec-bit script and an inner symlink → every path present with the same bytes and mode; the inner symlink is still a symlink with the same target.
  - `identical_copies_collapse`; `differing_copies_conflict_until_keep_is_given`; `name_clash_with_different_content_is_a_conflict`.
  - `changed_since_scan_is_refused`: wrong `expected_hash` → `Changed`, filesystem snapshot unchanged.
  - `backup_exists_before_original_changes`: fail the swap through an injected hook → original intact, backup present.
  - `interrupted_manage_recovers_on_next_command`: leave an intent file and a half-built staging dir, call `manage_skill` for another slug → first slug's original intact, no staging dir left.
  - `cross_device_move_falls_back_to_copy` (inject a rename that returns `EXDEV`).
  - `copy_link_mode_rolls_back` (inject a link function that returns `LinkMode::Copy`).
  - `already_managed_is_a_no_op`.
- [ ] **Step 2: Run** `cargo test -p scenery-daemon --lib local`. Expected: FAIL to compile.
- [ ] **Step 3: Implement.** Injection points are private function-pointer parameters on an inner `manage_skill_with(...)`; the public function passes the real ones.
- [ ] **Step 4: Run** the tests and `cargo test -p scenery-daemon managed_paths`. Expected: PASS.
- [ ] **Step 5: Commit**: `daemon: free-mode manage for skills (lossless, backup first, crash safe)`.

### Task 4: Turn off, turn on, remove (skills)

**Files:**
- Modify: `managed_paths/local.rs`, `local_tests.rs`; `managed_paths/inventory.rs` (+ tests)

**Interfaces:**
- Produces:

```rust
pub fn disable_skill(state: &AppState, home: &Path, id: &str) -> LocalResult;
pub fn enable_skill(state: &AppState, home: &Path, id: &str) -> LocalResult;
pub fn remove_skill(state: &AppState, home: &Path, id: &str) -> LocalResult;
```

- `disable_skill`: only for a `local_items` skill in state `managed`. Remove the Claude link, move the canonical directory to `<root>/disabled/<slug>/` (rename; copy-then-remove on `EXDEV`), delete its marker row, set state `disabled`. No backup needed: nothing is destroyed.
- `enable_skill`: only for state `disabled`. If something now exists at the canonical path: `Conflict`. Else move back, re-insert the marker row (`local_managed`, fresh tree hash), relink, state `managed`.
- `remove_skill`: for `managed` or `disabled`. Back the current tree up (journal `Adopted`), then delete link, directory and marker row; state `removed`.
- Inventory: `collect` adds one item per `local_items` skill in state `disabled` (`state: "disabled"`, `path` = masked canonical path, `client: "shared"`, `check` and `content_hash` computed on the `disabled/<slug>` tree). Removed items are not listed.

- [ ] **Step 1: Failing tests**: `disable_hides_the_skill_from_every_client` (no dir at canonical, no link, tree intact under `disabled/`); `enable_puts_it_back_and_relinks`; `disable_then_enable_is_byte_identical`; `enable_conflicts_when_the_path_is_taken`; `remove_backs_up_then_deletes`; `remove_a_disabled_skill`; `wrong_state_is_not_found` (disable an unmanaged id → `NotFound`); inventory `disabled_skill_is_listed_as_disabled`.
- [ ] **Step 2: Run** `cargo test -p scenery-daemon --lib local inventory`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the tests. Expected: PASS.
- [ ] **Step 5: Commit**: `daemon: free-mode turn off, turn on and remove for skills`.

### Task 5: Plugin off and on (Claude Code)

**Files:**
- Create: `crates/scenery-daemon/src/managed_paths/local_plugins.rs` (+ tests); `pub mod local_plugins;`

**Interfaces:**
- Produces:

```rust
pub fn set_plugin_enabled(state: &AppState, home: &Path, id: &str, enabled: bool) -> LocalResult;
```

- `id` must be `plugin:claude-code:<name>@<marketplace>`; other clients → `Unsupported`; marketplace `claude-plugins-official` → `Protected`; a key absent from `installed_plugins.json` → `NotFound`.
- Off: read `~/.claude/settings.json`, record the previous `enabledPlugins["<name>@<marketplace>"]` value (or `"absent"`) in `local_items.prev_value` the first time only, set the key to `false`, state `off`. On: write back the recorded previous value (remove the key when it was `"absent"`), delete the `local_items` row. Result `Off` / `On`.
- The write: parse, change the one key, write through `scenery_core::atomic_file` with the file's existing mode. Immediately before the rename, re-read the file; if its bytes differ from what was first read, start over (at most 3 attempts, then `Failed` with nothing written). Every other key and value must be semantically unchanged. A missing or non-object `enabledPlugins`, or unparseable JSON → `Failed`, nothing written.

- [ ] **Step 1: Failing tests**: `off_sets_false_and_records_previous`; `on_restores_true`; `on_removes_key_that_was_absent`; `second_off_keeps_the_first_previous_value`; `other_keys_are_untouched` (compare as `serde_json::Value` minus the one key, and file mode); `protected_marketplace_is_refused`; `other_clients_are_unsupported`; `unparseable_settings_fails_without_writing`; `concurrent_settings_change_is_not_lost` (a hook between read and write appends a new top-level key to the file → after the call that key is still present and the plugin key is `false`).
- [ ] **Step 2: Run** `cargo test -p scenery-daemon --lib local_plugins`. Expected: FAIL to compile.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the tests. Expected: PASS.
- [ ] **Step 5: Commit**: `daemon: free-mode plugin off/on for Claude Code`.

### Task 6: Restore

**Files:**
- Create: `crates/scenery-daemon/src/managed_paths/local_restore.rs` (+ tests)
- Modify: `crates/scenery-cli/src/uninstall.rs` (route free mode; reuse `purge_data_dir`)

**Interfaces:**
- Consumes: `local_state::list`, Task 3 to 5 functions, `RestoreJournal`, `install::presence::detect`.
- Produces:

```rust
pub struct RestoreReport { pub results: Vec<LocalResult>, pub set_aside: Vec<String> /* masked paths */ }
pub fn restore_all(state: &AppState, home: &Path) -> RestoreReport;
```

- "Restore original setup" means: every item goes back to where it was, **with its current content**. The user's edits since managing are kept; the backups are the fallback, not the source.
  - `managed` or `disabled` skill: remove the Claude link, then move the current tree to each path in `original_paths` (the first by rename, further ones by copy), delete the marker row.
  - `removed` skill: restore the backup tree from the journal to each original path.
  - `off` plugin: `set_plugin_enabled(.., true)`.
  - If an original path now holds something else, do not overwrite: put Scenery's copy at `<path>.scenery-restored` (adding `-2`, `-3` if taken), add it to `set_aside`, result `Restored` with a message saying so.
- `scenery uninstall` with `detect() == FreeMode` runs `recover_interrupted`, then `restore_all`, then `purge_data_dir(keep_restore_data = any result is Failed)` and prints the report. It does not stop daemons, sign out, touch the keychain or strip client configs. With `FullRunner` or `None` it behaves exactly as today.
- Marker sidecars: delete `.scenery-managed.json` only from directories that have a `local_items` row or a matching `managed_path_markers` row, never by the sidecar's presence alone.

- [ ] **Step 1: Failing tests**: `restore_returns_edited_content_to_original_paths` (manage `~/.claude/skills/b`, edit the shared copy, restore → `~/.claude/skills/b` is a real dir with the edited bytes, `~/.agents/skills/b` gone, no sidecar, no link); `restore_collapsed_skill_returns_to_both_paths`; `restore_disabled_skill`; `restore_removed_skill_from_backup`; `restore_turns_plugins_back_on`; `restore_never_overwrites_a_recreated_original`; `restore_leaves_unrelated_marker_dirs_alone` (a skill shipping its own `.scenery-managed.json`, never managed → untouched); cli `uninstall_in_free_mode_restores_and_purges` (data dir gone, no backups kept) and `failed_restore_keeps_backups`; `uninstall_with_full_runner_is_unchanged` (the existing uninstall tests still pass).
- [ ] **Step 2: Run** `cargo test -p scenery-daemon --lib local_restore` and `cargo test -p scenery-cli uninstall`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the tests. Expected: PASS.
- [ ] **Step 5: Commit**: `free mode: restore original setup; uninstall routes to it`.

### Task 7: The `scenery local` command

**Files:**
- Create: `crates/scenery-cli/src/local.rs` (+ unit tests), `crates/scenery-cli/tests/local_footprint.rs`
- Modify: `crates/scenery-cli/src/main.rs` (`Command::Local(local::LocalArgs)`), `CLAUDE.md` ("Free local mode, plan 2" section), `README.md` command list

**Interfaces:**
- Produces:

```
scenery local manage  --from <inventory.json> (--all | --id <id>...) [--keep <id>...] [--json]
scenery local disable <id>... [--json]
scenery local enable  <id>... [--json]
scenery local remove  <id>... [--json]
scenery local restore [--json]
```

- `--from` is an inventory JSON written by `scenery inventory --json` (`"schema": 1`); `manage` takes each item's `path` and `content_hash` from it. `--all` means every item with `kind == "skill"`, `state == "unmanaged"`, not `protected`. Skills are grouped by slug into one `manage_skill` call. `~`-masked paths are expanded against the current home; a path that does not expand to inside the home is `Failed`.
- `disable` / `enable` dispatch on the id prefix: `skill:` → Task 4, `plugin:` → Task 5, `mcp:` → `PaidOnly`.
- Output with `--json`: `{"schema": 1, "command": "<name>", "presence": "none|free_mode|full_runner", "results": [LocalResult...], "set_aside": [...]}` (`set_aside` for restore only). Without `--json`: one line per result, `<id>  <result>  <message>`.
- Exit codes: 0 every result is a success or a no-op; 1 at least one `Failed`; 2 usage error, run as root, or refused because a full runner is present; 3 at least one `Changed` or `Conflict` and no `Failed` (the app must rescan or ask).
- With `FullRunner`: `manage`, `remove`, `restore` and skill `disable` print one `Refused` result per requested item ("Scenery is already managing this Mac") and exit 2 without bootstrapping state. `enable` and plugin on/off proceed.
- `restore` with presence `None` prints "nothing to restore" and exits 0 without creating `state.db`.

- [ ] **Step 1: Failing tests.** Unit: `groups_sources_by_slug`; `all_selects_only_unmanaged_unprotected_skills`; `mcp_ids_are_paid_only`; `exit_code_mapping` (table of result sets → code); `refuses_when_full_runner_without_touching_state`; `path_outside_home_fails`. Integration `local_footprint.rs` with the real binary and a fixture HOME (`SCENERY_DISABLE_KEYCHAIN=1`, `SCENERY_REGISTRY_URL=http://127.0.0.1:9`):
  - `end_to_end`: `inventory --json` → `local manage --from … --all --json` → `inventory` shows `managed` → `local disable` → `inventory` shows `disabled` → `local enable` → `local restore --json` → the HOME snapshot (paths, sizes, modes, link targets; mtimes excluded) equals the snapshot from before `manage`, and the Scenery data dir is gone.
  - `only_expected_paths_change_on_manage`: after `manage`, every changed or new path is under the Scenery data dir, `~/.agents/skills/<slug>` or `~/.claude/skills/<slug>`.
  - `no_process_survives_and_no_agent_is_installed`: no LaunchAgent plist appears; `pgrep -f` for the test binary is empty.
  - `restore_with_nothing_managed_creates_nothing`.
  - `manage_with_stale_inventory_exits_3` (edit the skill after `inventory`).
- [ ] **Step 2: Run** `cargo test -p scenery-cli local`. Expected: FAIL (unknown subcommand).
- [ ] **Step 3: Implement** the subcommand and docs.
- [ ] **Step 4: Run** `cargo test --workspace`, `cargo clippy --workspace --all-targets`, `cargo fmt --check`. Then `otool -L target/debug/scenery` still lists only system libraries, and `grep -n "Command::new" crates/scenery-cli/src/local.rs crates/scenery-daemon/src/managed_paths/local*.rs` prints nothing.
- [ ] **Step 5: Commit**: `cli: scenery local manage/disable/enable/remove/restore`. Move the board card "FREE 2" to Done.
