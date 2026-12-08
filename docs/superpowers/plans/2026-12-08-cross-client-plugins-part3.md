# One Plugin, Every Client, Part 3 (MCP servers and hooks for Codex, Cursor, Gemini CLI) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** In free mode, a plugin's bundled **MCP servers** reach Codex, Cursor and Gemini CLI as entries in each client's documented config file, and its **hooks** reach the clients whose documentation shows they take them (Codex: Claude-format hooks in `~/.codex/hooks.json`; Cursor: only a Cursor hook file the repo ships). Every entry belongs to the plugin (turned off, updated, removed and restored with it, never on its own), every config edit is byte-exact, recorded and reversed exactly, a name the user already has is left alone and reported, and the install card names per client the servers it starts and the hooks it runs.

**Architecture:** A sibling of part 2's file engine, the **config engine** (`market/adapters/config_parts.rs`), plans, writes, takes out, puts back and swaps recorded edits in client config files. It has three edit kinds, each reversible on its own: a JSON member (Cursor `mcp.json`, Gemini `settings.json`), a JSON array element (hooks in `~/.codex/hooks.json`, `~/.cursor/hooks.json`), and an appended, marked TOML block (Codex `config.toml`). The JSON kinds go through the existing byte-exact editor (`local/json_edit.rs`, which gains array elements); the TOML kind is a new small editor (`local/toml_block.rs`). Each client spec (`codex.rs`, `cursor.rs`, `gemini.rs`) gains two pure functions that turn the plugin's neutral MCP and hook description into entries for that client (or a skip with a reason). Records reuse `ClientRecord.edits` (`ConfigEdit`), so the orchestrator (`managed_paths/local/market_plugin.rs`) runs config parts right after file parts, under the same lock, `adding`, recovery and restore.

**Tech Stack:** Rust (`scenery-daemon`, `scenery-cli`, `scenery-core`; existing `toml_edit` 0.25 in `scenery-daemon`, `serde_json`, `tempfile`, `mockito`), Swift 5 SwiftPM `apps/macos`. No client binary is run, by code or by hand.

**Spec:** `docs/superpowers/specs/2026-12-06-cross-client-plugins-design.md`, build order step 3, the "MCP servers" and "Hooks" rows of the table. Builds on `docs/superpowers/plans/2026-12-07-cross-client-plugins-part2.md` (merged; runner `CLAUDE.md` "Cross-client plugins, part 2 (commands and agents)"). Language servers stay `no_client_support`; Claude Code stays native (it already gets MCP servers and hooks inside its plugin).

## Owner ruling replacing the proof gate (2026-12-07, unchanged from part 2)

"As long as they land in the right path for those clients we can assume they will work for now." Each client's gate is its **official documentation**, checked on 2026-12-07 while writing this plan and recorded below. Each client task re-reads the cited pages first, pins paths and formats in a contract test and cites the URL and date in a code comment. Anything the documentation does not confirm ships as "skipped, not supported yet" (`not_yet` with a note) or as a named loss, never as a guess. The live proof stays design build step 5.

### What the documentation confirms (checked 2026-12-07)

**Claude Code (the source format)**
- <https://code.claude.com/docs/en/plugins-reference.md>: MCP servers come from `.mcp.json` at the plugin root, then `plugin.json` / marketplace entry `mcpServers` (path, inline map, `.mcpb` bundle, or an array; "a server name declared later replaces an earlier one"). Hooks come from `hooks/hooks.json` (top-level `"hooks"` wrapper) merged with `plugin.json` `hooks` (path, inline event map, or array). `${CLAUDE_PLUGIN_ROOT}` (absolute path of the installed plugin) and `${CLAUDE_PLUGIN_DATA}` (`~/.claude/plugins/data/<id>/`) resolve in hook `command`/`args` and MCP stdio `command`/`args`/`env`, remote `url`/`headers`; `${user_config.KEY}` resolves in MCP config. Shell-form hooks should quote the variable ("wrap the variable in double quotes so a path with spaces stays one word"); exec-form hooks use `args`. The describer already parses all of this (`market/plugin.rs` `hooks_of`, `servers_of`), today keeping only names and command lines.

**Codex** (developers.openai.com redirects to learn.chatgpt.com)
- MCP: <https://learn.chatgpt.com/docs/extend/mcp?surface=cli> (from `https://developers.openai.com/codex/mcp`). `~/.codex/config.toml`, "Configure each MCP server with a `[mcp_servers.<server-name>]` table". Stdio: `command` (required), `args`, `env` ("Environment variables to set"), `env_vars` ("Environment variables to allow and forward"), `cwd`. Streamable HTTP: `url`, `bearer_token_env_var`, `http_headers`, `env_http_headers`. Also `startup_timeout_sec`, `tool_timeout_sec`, `enabled` ("Set `false` to disable a server without deleting it"), `enabled_tools`, `disabled_tools`. No variable interpolation is documented; no name rule beyond the table syntax; SSE is not listed.
- Hooks: <https://learn.chatgpt.com/codex/hooks.md>. User file `~/.codex/hooks.json` ("If `CODEX_HOME` is unset"); hooks may also be inline `[hooks]` in `config.toml` (one layer with both "merges them and warns at startup. Prefer one representation per layer"). Shape: `{"hooks": {"<Event>": [{"matcher": "...", "hooks": [{"type": "command", "command": "...", "timeout": 30}]}]}}`; `timeout` in seconds; handler types `command` and `mcp_tool` (`prompt`, `agent` "parsed but skipped"). Events: `PreToolUse`, `PermissionRequest`, `PostToolUse`, `PreCompact`, `PostCompact`, `UserPromptSubmit`, `SubagentStop`, `Stop`, `PreModelRequest`, `PostModelRequest`, `Interrupt`, `SessionStart`, `SubagentStart`, `SessionEnd`. Stdin carries `session_id`, `transcript_path`, `cwd`, `hook_event_name`, `tool_name`, `tool_input`, …; exit 2 blocks with stderr as the reason; `hookSpecificOutput.permissionDecision`, legacy `"decision": "block"`. Matchers are regexes on tool names: `Bash`, `apply_patch` (also matched by `Edit`/`Write`), `mcp__<server>__<tool>`, `spawn_agent` (also `Agent`); hosted tools like `WebSearch` are not covered. "Hooks are enabled by default"; `[features] hooks = false` turns them off. "Before a non-managed hook can run, Codex requires you to review and trust the exact hook definition" (`/hooks`). Plugins: `hooks/hooks.json` in the plugin root, overridable by `.codex-plugin/plugin.json` `hooks`; "Codex also sets `CLAUDE_PLUGIN_ROOT` and `CLAUDE_PLUGIN_DATA` for compatibility with existing plugin hooks" (plugin hooks only, not user hooks).
- Not confirmed: that every Claude hook field runs unchanged (the page never says "same as Claude Code"); unknown handler keys (`async`, `shell`, `powershell`, `args`) are not mentioned.

**Cursor** (cursor.com/docs redirects to docs.grok.com/build; the pages say "Grok Build" but keep the `.cursor/` paths)
- MCP: <https://docs.grok.com/build/agents-window/mcp> (from `https://cursor.com/docs/context/mcp`). "Create ~/.cursor/mcp.json in your home directory for tools in every project"; top level `mcpServers`; stdio `type` (required, `"stdio"`), `command`, `args`, `env`, `envFile`; remote `url`, `headers`, `auth`. Interpolation in `command`, `args`, `env`, `url`, `headers`: `${env:NAME}`, `${userHome}`, `${workspaceFolder}`, `${workspaceFolderBasename}`, `${pathSeparator}`/`${/}`. No `disabled` field (the toggle lives in the app). Names and comments: not documented.
- Hooks: <https://docs.grok.com/build/agents-window/hooks> (from `https://cursor.com/docs/agent/hooks`). "For user-level hooks that apply globally, create `~/.cursor/hooks.json`"; top level `version` ("Must be a positive integer (use `1`)") and `hooks` (event name to array of definitions with `command`, `type` (`command` default or `prompt`), `timeout`, `loop_limit`, `failClosed`, `matcher`). User hooks "Run from `~/.cursor/`"; plugin hooks run from the plugin folder (`CURSOR_PLUGIN_ROOT`). Events: `sessionStart`, `sessionEnd`, `preToolUse`, `postToolUse`, `postToolUseFailure`, `subagentStart`, `subagentStop`, `beforeShellExecution`, `afterShellExecution`, `beforeMCPExecution`, `afterMCPExecution`, `beforeReadFile`, `afterFileEdit`, `beforeSubmitPrompt`, `preCompact`, `stop`, `afterAgentResponse`, `afterAgentThought`, `beforeTabFileRead`, `afterTabFileEdit`, `workspaceOpen`.
- Plugin hook file: <https://docs.grok.com/build/agents-window/reference/plugins.md> (from `https://cursor.com/docs/reference/plugins.md`). `.cursor-plugin/plugin.json` `hooks`: "Path to hooks config file, or inline hook config"; default `hooks/hooks.json`, "Parsed for hook event names"; `${CURSOR_PLUGIN_ROOT}` (and `${CLAUDE_PLUGIN_ROOT}`) expand to the plugin's install path in plugin configs.
- Cursor also "supports loading hooks from third-party tools like Claude Code" (project `.claude/settings.json`); whether it runs Claude plugin hooks is not documented, so Claude hooks are never written for Cursor.

**Gemini CLI**
- MCP: <https://raw.githubusercontent.com/google-gemini/gemini-cli/main/docs/tools/mcp-server.md> and <https://raw.githubusercontent.com/google-gemini/gemini-cli/main/docs/reference/configuration.md>. `~/.gemini/settings.json` `mcpServers`; one of `command` (stdio), `url` (SSE), `httpUrl` (streamable HTTP); `args`, `env`, `cwd`, `headers`, `timeout` (ms), `trust`, `description`, `includeTools`, `excludeTools`. "String values within your `settings.json` … can reference environment variables": `$VAR_NAME`, `${VAR_NAME}`, `${VAR_NAME:-DEFAULT_VALUE}`. "Do not use underscores (`_`) in your MCP server names". `mcp.allowed` / `mcp.excluded` lists; disabled state also in `~/.gemini/mcp-server-enablement.json`. Comments: not documented.
- Hooks: <https://raw.githubusercontent.com/google-gemini/gemini-cli/main/docs/hooks/index.md>, configuration reference above. User hooks in `settings.json` `hooks` (`BeforeTool`, `AfterTool`, `BeforeAgent`, `AfterAgent`, `Notification`, `SessionStart`, `SessionEnd`, `PreCompress`, `BeforeModel`, `AfterModel`, `BeforeToolSelection`); `hooksConfig.enabled` default `true`. Extensions: <https://raw.githubusercontent.com/google-gemini/gemini-cli/main/docs/extensions/reference.md> says only "Define hooks in a `hooks/hooks.json` file within your extension directory"; its format is **not documented**, and that path is the same file Claude plugins use.
- **Not confirmed, so not supported yet:** what makes a repo file "Gemini's own hook file". Gemini hooks ship `skipped`/`not_yet` (note "Gemini's hook file for extensions is not documented yet").

## Decisions this plan makes (owner may overrule)

1. **One config engine beside the file engine.** Config parts are recorded as `ConfigEdit`s in `ClientRecord.edits` (already in the record, empty for parts clients today) and go through `config_parts.rs`; the file engine (`parts.rs`) is unchanged except that the planner calls the new client functions.
2. **Entry names are `<plugin>-<server>`**, or `<plugin>` alone when the server has the plugin's name, with every character outside `[A-Za-z0-9-]` turned into `-`, runs of `-` collapsed, at most 64 characters (`config_key`). This is a bare TOML key, has no `_` (Gemini's rule) and reads like the plugin. The name a client gets is shown as the part's `key`.
3. **Codex `config.toml` is edited by appending one marked block per plugin**, never by re-serialising. Justification and the edge rules are in Task 1 ("TOML block editor"). Codex hooks go to `~/.codex/hooks.json` (JSON, the byte-exact editor), never to `config.toml`.
4. **Turn off takes the entries out of the file and Turn on puts them back** (the recorded value, re-checked for a clash), for every client and both kinds. Codex's documented `enabled = false` is not used: Cursor has no such field and Gemini's lives in the user's own list, so one rule for all is simpler and leaves nothing of the plugin in a config file while it is off.
5. **Codex takes the plugin's Claude hooks as written** (the docs show the same file shape, event names, stdin fields and exit code 2), with four limits, each shown: an event Codex does not list is skipped (`no_client_support`); a handler that is not `type: "command"` or uses exec-form `args` is skipped; handler keys Codex does not document (anything but `type`, `command`, `timeout`) are left out with loss `other_settings`; a matcher naming Claude tools Codex does not have (`Read`, `Grep`, `Glob`, `LS`, `WebFetch`, `WebSearch`, `NotebookEdit`, `TodoWrite`, `Task`) gets loss `hook_matcher` naming them. When the plugin folder ships `.codex-plugin/plugin.json` with a `hooks` key, that (Codex's own) file or inline value is used instead, and an empty one means "no hooks for Codex" (`not_for_this_client`). If `config.toml` holds an inline `[hooks]` table or `[features] hooks = false`, Codex hooks are skipped `client_settings`.
6. **Cursor hooks only from a Cursor hook file the repo ships**: the `hooks` of the plugin folder's `.cursor-plugin/plugin.json`, else its `hooks/hooks.json` only when every event in it is a Cursor event name. A command whose first word starts with `./` is made absolute against Scenery's copy of the plugin (user hooks run from `~/.cursor/`); any other relative path in a command skips that event (`relative_path`). Without such a file: `no_hook_file`.
7. **Gemini hooks are not supported yet** (`not_yet`, note above). Gemini gets MCP servers.
8. **Variables.** `${CLAUDE_PLUGIN_ROOT}` (and Cursor's `${CURSOR_PLUGIN_ROOT}` in a Cursor hook file) becomes the plugin store path everywhere. In a shell-form hook command it is quoted so the space in `Application Support` stays one word (`shell_root`, Task 2). `${CLAUDE_PLUGIN_DATA}`, `${CLAUDE_PROJECT_DIR}` and `${user_config.*}` skip that server or hook event (`variables`, note names them). Other `${NAME}`: Codex forwards an env entry written exactly `"NAME": "${NAME}"` through `env_vars` and skips the server for any other use (Codex documents no interpolation); Cursor rewrites `${NAME}` to `${env:NAME}` and skips `${NAME:-default}`; Gemini keeps them (documented for every string). A plain `$` that is not `${` in a Gemini string gets loss `gemini_syntax` (detail "a $ is read as a variable").
9. **An entry the user changed is set aside, then removed.** At uninstall, update and restore an MCP entry (or TOML table, or hook element found by the store path in its command) whose value differs from what Scenery wrote is saved whole to `~/Scenery-restored/<plugin>-<client>-<mcp|hook>-<name>[-N].<json|toml>` (listed in `set_aside`) and then taken out, so no entry is left pointing at a removed plugin. An entry the user deleted counts as removed. During recovery of an edit that was never confirmed written, a differing value is the user's and is left alone.
10. **The plugin store is written whenever a parts client gets a command, an agent, an MCP server or a hook** (part 2 Decision 8 widened).
11. **Clashes include what the client also reads**: an MCP key is taken if the file holds it as a member, a TOML table, a dotted key or an inline-table member, or another Scenery plugin's record wrote it. Gemini also skips a server its `mcp.allowed` list leaves out or `mcp.excluded` names (`client_settings`; Scenery never edits those lists).
12. **A config file that cannot be edited safely skips only the config parts** of that client (`config_unusable`, note names the file and why: a link, not plain JSON (comments), not valid TOML, `mcp_servers` not a plain table, hooks not an object); its commands, agents and skills still go.

## Global Constraints

- No host dependencies: shipped code writes files and runs nothing; no client binary, git or CLI, not even by hand in this plan.
- Free mode only; with a full runner every command keeps its refused result. Network only in `market add`/`refresh`.
- Config edits touch only keys Scenery adds; a JSON edit is byte-exact (only the member or element and its comma change; key order, whitespace, escapes, CRLF and the final newline stay); the TOML edit appends and removes one exact byte range. A file is never rewritten from a parsed tree. Each edit is recorded before it is written and verified after.
- Nothing the user has is overwritten or deleted: a clash is `skipped`/`name_taken`; an edited entry is set aside (Decision 9); a file or JSON parent is removed only when the client ledger says Scenery made it and it is empty again.
- Each client is all-or-nothing and independent: a failure undoes that client's config edits (reverse order) and files, and leaves every other client's result.
- MCP stays a paid tier for management: `mcp:` ids keep answering `paid_only`; plugin entries are not inventory rows of their own and never reach paid discoveries.
- Disclosure, not consent: per client, the plan lists `starts_mcp` (name and the plugin's command line, never `env` or header values) and `runs_hooks`; findings never block. Paths `~`-masked; output never says "safe" or "clean".
- Tests use a throwaway `HOME` only (temp dirs; `crates/scenery-cli/tests/*_footprint.rs` keep passing); never the real home, never a client.
- `cargo test -p scenery-core` full run hangs on this Mac: use `--lib` for that crate. App fixtures are recorded only by `crates/scenery-cli/tests/app_contract.rs` (`SCENERY_UPDATE_APP_FIXTURES=1`). App tests only via `apps/macos/scripts/test.sh`; every string in `Copy`; macOS 12 floor; plain short copy, no em dashes.
- Rust: `cargo clippy --all-targets -- -D warnings` and `cargo fmt --check` clean before each commit.
- Commits on branch `cross-client-plugins-3` in worktree `../scenery-worktrees/cross-client-plugins-3` (from `main`); no Claude co-author or session trailers; never weekdays 9am-5pm ET. No runner version bump.

## Review Focus

1. **A config file the editors must not touch**: `~/.gemini/settings.json` with `//` comments; `~/.cursor/mcp.json` a symlink into a dotfiles repo; `~/.codex/config.toml` with `mcp_servers = { a = { command = "x" } }` (inline), invalid TOML, CRLF line ends, no final newline, mode 0600. Expected: config parts `skipped`/`config_unusable` with the file named, other parts installed, bytes and mode untouched; where an edit is allowed, install then uninstall leaves the file byte-identical. (Task 1 `*_byte_exact_*`, `*_refuses_*`; Task 3 `unusable_config_skips_only_config_parts`.)
2. **A name the user already has**: `[mcp_servers.supermemory]` written by the user, `mcp_servers.supermemory.command = "x"` as a dotted key, `mcpServers.supermemory` in Cursor or Gemini, two plugin servers that map to one key. Expected: `skipped`/`name_taken` with `key` and file, nothing written for that server, reported in plan and result. (Task 4 `codex_mcp_name_taken_*`, Task 5 `*_name_taken_*`, Task 2 `two_servers_one_key_is_name_taken`.)
3. **The file changes after install**: the user edits a value inside the Codex block, Codex (or the paid runner's `toml_edit` writer) rewrites `config.toml` and the marker comments move or vanish, the user adds a table after the block, the user deletes the entry, Cursor reorders `mcp.json`. Expected: removal is the exact range when intact, else the one table is removed by its own byte span; an edited value is set aside then removed; a table that is not Scenery's is never removed; a deleted entry counts as removed. (Task 1 `toml_*` tests, Task 3 `remove_sets_aside_edited_entry`.)
4. **Crash in the middle**: after the record is saved but before the write, between `config.toml` and `hooks.json` of one client, in the middle of an update that swaps the block. Expected: the next plugin-level command removes exactly what was written (an entry equal to the recorded or the next value), leaves a differing never-confirmed value alone, and the files are byte-identical to before. (Task 3 `crash_after_each_edit_is_undone`, Task 6 `crash_mid_update_restores_old_entries`.)
5. **Paths and variables that break when moved**: an unquoted `${CLAUDE_PLUGIN_ROOT}/x.sh` hook command with the store's space, a home folder with an apostrophe (`/Users/o'brien`), `"API_KEY": "${API_KEY}"`, `${CLAUDE_PLUGIN_DATA}`, a Cursor `./hooks/run.cmd`, a literal `$` in a Gemini arg. Expected: the written command runs the same file as one word (`sh -n` is not used; asserted by a pure tokeniser test), forwarded or rewritten variables per Decision 8, everything else skipped `variables` or a named loss. (Task 2 `shell_root_*`, `variables_*`.)

---

### Task 1: Editors: JSON array elements and the TOML block

**Files:**
- Modify: `crates/scenery-daemon/src/managed_paths/local/json_edit.rs`, `json_edit_tests.rs`
- Create: `crates/scenery-daemon/src/managed_paths/local/toml_block.rs`, `toml_block_tests.rs`; `mod.rs` (`pub(crate) mod toml_block;`)
- Modify: `managed_paths/local/fsops.rs` (`set_aside_bytes`)

**Interfaces:**
```rust
// json_edit.rs
pub(crate) enum MemberEdit<'a> {
    Insert { .. }, Replace { .. }, Remove { .. },               // unchanged
    /// The array at `path` must exist. Appends `value` as its last element.
    Append { path: &'a [&'a str], value: &'a Value },
    /// Removes the LAST element of the array at `path` equal to `value` (parsed compare);
    /// `Ok(changed: false)` when none is equal or the array is absent.
    RemoveElement { path: &'a [&'a str], value: &'a Value },
}
// The scanner gains array element spans (scan_array -> Arr { open, elems: Vec<(start, end)> }).
// Every message takes the file's label: SCAN_FAIL becomes a function of the label
// (today it names ~/.claude/settings.json for every file).
pub(crate) fn elements_at(path: &Path, member: &[&str]) -> Result<Option<Vec<Value>>, EditError>;

// toml_block.rs
pub(crate) struct Block { pub begin: String, pub end: String, pub body: String } // body = toml_edit output of only Scenery's tables
pub(crate) fn render(plugin_key: &str, tables: &[(Vec<String>, toml_edit::Table)]) -> Block;
pub(crate) enum TomlState { Absent, Blank(Vec<u8>), Text(String) }
pub(crate) fn read(path: &Path) -> Result<TomlState, TomlError>;              // refuses a link, non-UTF-8, a BOM, text toml_edit rejects
pub(crate) fn taken(text: &str, table: &[String]) -> Result<bool, TomlError>; // header table, dotted key or inline member at that path
pub(crate) fn can_append(text: &str, tables: &[Vec<String>]) -> Result<(), TomlError>; // parse(text + block) == parse(text) + tables, or Err(NotAPlainTable(..))
pub(crate) fn append(path: &Path, block: &Block, tables: &[Vec<String>], create: bool) -> Result<Appended, TomlError>;
pub(crate) struct Appended { pub text: String /* exact bytes added, lead "\n" included */, pub created_file: bool }
pub(crate) fn remove(path: &Path, text: &str, tables: &[(Vec<String>, serde_json::Value)], confirmed: bool,
                     set_aside: &mut dyn FnMut(&str /*table*/, &str /*its text*/) -> anyhow::Result<()>) -> Result<Removed, TomlError>;
pub(crate) enum Removed { Exact, ByTable { set_aside: usize }, Nothing }
pub(crate) enum TomlError { Symlink, NotUtf8, NotToml, NotAPlainTable(String), KeepsChanging, VerifyFailed, Io(String) }
impl TomlError { pub fn message(&self, label: &str) -> String }

// fsops.rs
pub(crate) fn set_aside_bytes(home: &Path, slug: &str, file_name: &str, bytes: &[u8]) -> Result<PathBuf>; // ~/Scenery-restored/<slug>[-N]/<file_name>
```
Rules:
- **JSON Append**: insert `,<json>` before the closing `]`, copying the whitespace that precedes the current last element (so a multi-line array stays multi-line); into `[]` as `[<json>]`. **RemoveElement** removes the element and its separating comma, taking the whitespace back the way `remove_at` does, so Append then RemoveElement on an unchanged file is byte-identical. Both verify: the parsed result equals the parsed original with only that element added or removed; read-compare-write loop and post-write re-read as `edit_file_with`.
- **TOML block** (Decision 3). Why an appended block and not a `toml_edit` rewrite: appending keeps every original byte as an exact prefix (byte-exact by construction), a new `[mcp_servers.<key>]` table is valid at the end of any TOML file whose `mcp_servers` is a plain table or absent, and removal is one byte range. The block:
  ```toml

  # >>> scenery plugin supermemory@scn-o-r >>>
  # Added by Scenery with this plugin; Scenery removes it with the plugin.
  [mcp_servers.supermemory]
  command = "node"
  args = ["/Users/a/Library/Application Support/Scenery/market/plugins/scn-o-r/supermemory/hooks/mcp-proxy.js", "https://mcp.supermemory.ai/mcp"]
  # <<< scenery plugin supermemory@scn-o-r <<<
  ```
  In a non-empty file the block starts with a line break when the file does not end in one, then one blank line, then the begin marker; in a new or blank file it starts at the marker. The exact added bytes (`Appended.text`) are recorded. The body is rendered by `toml_edit` from a document holding only Scenery's tables (string escaping is the library's); `env`, `http_headers` are inline tables so the block has one header per server. Edge rules:
  - **File does not exist**: created with the block only (no lead), mode 0600 (it may hold tokens), `created_file`; it is deleted at removal when what is left is empty or whitespace and the client ledger lists it. **Blank file**: its bytes go in `ledger.blanks` and are written back.
  - **A link** (dotfiles): refused (`Symlink`), so the plan skips config parts (`config_unusable`). Nothing is written through it.
  - **Duplicate names**: `taken` before writing; `can_append` parses `text + block` and requires it to equal the old tree plus exactly Scenery's tables, which also refuses an inline `mcp_servers = {...}`, a non-table `mcp_servers` and dotted-key forms that would make the append invalid (`NotAPlainTable`).
  - **Removal**: (1) if `text` occurs exactly once, cut that range and verify the tree equals the old tree minus Scenery's tables; (2) else (markers moved or dropped, block edited, file reformatted) find each of Scenery's tables by header with `toml_edit`'s parsed spans and cut from its header line to the line before the next header or end of file, leaving comment lines directly above the next header (they belong to it) and dropping Scenery's marker lines only when they sit right beside the cut; a table whose value differs from the recorded value is handed to `set_aside` first when `confirmed`, and left alone when not; (3) verify the tree equals the old tree minus the removed tables, else `VerifyFailed` and nothing is written (the record stays; the message says which table to take out by hand). A table that is not Scenery's is never cut. Absent table: nothing.
  - **The user edits inside the block** or **Codex rewrites the file**: both land in (2). **Crash safety**: the caller records the block before `append`; `append` re-reads before writing (three attempts, like `edit_file_with`), writes with `write_atomic` (keeps the file's mode), re-reads and checks the tables are there.
  - CRLF files: the block uses `\r\n` when the file's first line ending is `\r\n`.

- [ ] **Step 1: Write the failing tests**

`json_edit_tests.rs`:
```rust
#[test] fn append_then_remove_element_is_byte_exact() { /* multi-line, one-line, empty array, CRLF, no final newline: bytes identical after the pair */ }
#[test] fn append_copies_the_last_elements_indentation() {}
#[test] fn remove_element_takes_the_last_equal_one_and_ignores_unequal() {}
#[test] fn append_refuses_a_non_array_and_a_link() {}
#[test] fn messages_name_the_file_given() { /* "~/.cursor/hooks.json is not plain JSON ..." */ }
```
`toml_block_tests.rs`:
```rust
#[test] fn toml_append_then_remove_is_byte_exact() { /* with and without final newline, CRLF, comments, root keys after nothing */ }
#[test] fn toml_block_bytes_are_pinned() { /* exact bytes of the block above for a server with args, env inline table */ }
#[test] fn toml_created_file_is_deleted_and_blank_file_restored() {}
#[test] fn toml_refuses_link_inline_mcp_servers_and_invalid_toml() {}
#[test] fn toml_taken_sees_header_dotted_and_inline_forms() {}
#[test] fn toml_markers_dropped_removes_only_our_table() { /* file re-emitted by toml_edit without the comments; a user table after ours survives */ }
#[test] fn toml_user_table_added_after_block_survives() {}
#[test] fn toml_edited_value_is_set_aside_when_confirmed_and_kept_when_not() {}
#[test] fn toml_mode_0600_is_kept() {}
#[test] fn toml_changed_between_read_and_write_retries() {}
```
`fsops` test: `set_aside_bytes_numbers_a_taken_folder`.

- [ ] **Step 2: Run to verify they fail** — `cargo test -p scenery-daemon --lib managed_paths::local::json_edit managed_paths::local::toml_block managed_paths::local::fsops` → FAIL to compile.
- [ ] **Step 3: Implement** the Interfaces and Rules.
- [ ] **Step 4: Run to verify they pass** — same command, then `cargo test -p scenery-daemon --lib managed_paths::local` (the Claude Code native tests must still pass with the label change) → PASS.
- [ ] **Step 5: Commit**
```bash
git add crates/scenery-daemon
git commit -m "market: byte-exact JSON array elements and an appended, marked TOML block for client config files"
```

---

### Task 2: Neutral MCP and hook description, variables, config keys (pure)

**Files:**
- Modify: `crates/scenery-daemon/src/market/plugin.rs`, `plugin_tests.rs`
- Create: `crates/scenery-daemon/src/market/adapters/config_parts.rs` (pure half), `config_parts_tests.rs`
- Modify: `market/adapters/mod.rs` (new types below)

**Interfaces:**
```rust
// plugin.rs — PluginDescription gains (never serialised, re-read from the snapshot like `entry`):
#[serde(skip)] pub mcp_defs: Vec<McpDef>,       // same order and names as `mcp_servers`
#[serde(skip)] pub hook_sources: Vec<HookSource>,
pub struct McpDef { pub name: String, pub config: Map<String, Value> }   // the last declaration of the name wins (docs)
pub struct HookSource { pub origin: HookOrigin, pub value: Value /* the event map */, pub file: Option<String> /* tree-relative */ }
pub enum HookOrigin { Claude, Codex, Cursor }
// Codex: `.codex-plugin/plugin.json` `hooks` in the plugin folder (path relative to that file, or inline; `{}` = none).
// Cursor: `.cursor-plugin/plugin.json` `hooks`, else `hooks/hooks.json` when every event in it is a Cursor event.
// A referenced file outside `desc.files` (not in the store) makes that source unreadable.

// mod.rs
// PartDelivery gains Config                         -> "config"
// SkipReason gains ConfigUnusable, ClientSettings, Variables, NoHookFile, NotForThisClient, RelativePath
//   -> "config_unusable" | "client_settings" | "variables" | "no_hook_file" | "not_for_this_client" | "relative_path"
// PartPlan gains: #[serde(default, skip_serializing_if = "Option::is_none")] pub key: Option<String> // the server's name in this client
// EditOp gains:
//   AppendElement { path: Vec<String>, value: Value }
//   TomlBlock { text: String, tables: Vec<(Vec<String>, Value)> }
// ConfigEdit gains: #[serde(default)] part: Option<String> ("mcp:<key>" | "hook:<event>"),
//                   #[serde(default = "yes")] written: bool, #[serde(default)] off: bool,
//                   #[serde(default, skip_serializing_if = "Option::is_none")] next: Option<EditOp> // in-flight update only

// config_parts.rs (pure)
pub const CODEX_HOOK_EVENTS: &[&str];   // the 14 names above
pub const CURSOR_HOOK_EVENTS: &[&str];  // the 21 names above
pub const CODEX_MISSING_TOOLS: &[&str] = &["Read", "Grep", "Glob", "LS", "WebFetch", "WebSearch", "NotebookEdit", "NotebookRead", "TodoWrite", "Task"];
pub fn config_key(plugin: &str, server: &str) -> Option<String>; // Decision 2; None when nothing is left
pub fn shell_root(command: &str, var: &str, root: &str) -> Result<String, String>;
pub fn argv_root(s: &str, root: &str) -> String;                   // plain replace (argv, env, url)
pub struct Vars { pub plugin_root: bool, pub blocked: Vec<String>, pub env: Vec<String> /* other ${NAME} */, pub defaults: Vec<String> /* ${NAME:-x} */ }
pub fn vars_in(v: &Value) -> Vars;
pub enum ConfigOut { Member { file: PathBuf, path: Vec<String>, value: Value }, Element { file: PathBuf, path: Vec<String>, value: Value }, Table { file: PathBuf, table: Vec<String>, value: toml_edit::Table } }
pub enum ConfigTranslation { Write { outs: Vec<ConfigOut>, key: Option<String>, losses: Vec<Loss> }, Skip { reason: SkipReason, note: Option<String> } }
```
Rules:
- `shell_root(command, "${CLAUDE_PLUGIN_ROOT}", root)`: walks the command with a POSIX quote state. Inside `"..."` the variable becomes `root` with `"`, `$`, `` ` ``, `\` escaped; inside `'...'` it becomes `root` (Err when `root` holds `'`); outside quotes it becomes `"<escaped root>"`. A newline or NUL in `root` is Err. Err skips the event `variables` (note "the plugin folder path cannot be written into this command").
- `vars_in`: `${CLAUDE_PLUGIN_ROOT}` sets `plugin_root`; `${CLAUDE_PLUGIN_DATA}`, `${CLAUDE_PROJECT_DIR}`, `${user_config.*}` go to `blocked`; other `${NAME}` to `env`; `${NAME:-d}` to `defaults`.
- Description: `servers_of` keeps the whole config of each server for `mcp_defs` (`.mcp.json` with or without the `mcpServers` wrapper, then entry, then `plugin.json`); `mcp_servers` (name and command line) is unchanged. An `.mcpb`/`.dxt` bundle stays an `also_runs` `mcp_bundle` and is never written to another client.

- [ ] **Step 1: Write the failing tests**

`config_parts_tests.rs`:
```rust
#[test] fn config_key_rules() { /* ("supermemory","supermemory") -> "supermemory"; ("w","lint_mcp") -> "w-lint-mcp"; ("w","a..b") -> "w-a-b"; 70 chars -> 64; ("w","__") -> "w" */ }
#[test] fn shell_root_quotes_outside_quotes() { /* "${CLAUDE_PLUGIN_ROOT}/x.sh a" -> "\"/H/Library/Application Support/S/x\"/x.sh a" */ }
#[test] fn shell_root_inside_double_and_single_quotes() { /* "node \"${CLAUDE_PLUGIN_ROOT}/a.js\"" unchanged shape */ }
#[test] fn shell_root_escapes_and_refuses() { /* root "/Users/o\"x" escaped; root with ' inside single quotes -> Err; newline -> Err */ }
#[test] fn shell_root_result_tokenises_to_one_word() { /* a small POSIX word splitter in the test confirms the path is one word in every case */ }
#[test] fn vars_in_sorts_every_kind() {}
#[test] fn two_servers_one_key_is_name_taken() { /* "lint-mcp" and "lint_mcp" -> second skipped name_taken note "same name as mcp_server:lint-mcp" (via Claims, Task 3) */ }
```
`plugin_tests.rs`: `mcp_defs_keep_full_config_and_last_declaration_wins`, `mcp_defs_are_never_serialised`, `codex_manifest_hooks_override_and_empty_means_none`, `cursor_hook_file_from_manifest_or_cursor_events_only`, `hook_file_outside_the_tree_is_unreadable`.

- [ ] **Step 2: Run to verify they fail** — `cargo test -p scenery-daemon --lib market::plugin market::adapters::config_parts` → FAIL to compile.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to verify they pass** — `cargo test -p scenery-daemon --lib market::` → PASS (every existing plan test unchanged: no client uses the new functions yet).
- [ ] **Step 5: Commit**
```bash
git add crates/scenery-daemon
git commit -m "market: full MCP and hook description of a plugin, config keys and plugin-root quoting for client configs"
```

---

### Task 3: Config engine: plan, apply, remove, turn off and on, update (with a fake client)

**Files:**
- Modify: `crates/scenery-daemon/src/market/adapters/config_parts.rs` (engine half), `config_parts_tests.rs`
- Modify: `market/adapters/parts.rs` (`PartsClient` gains two methods; planner fills config parts, `runs_hooks`, `starts_mcp`), `parts_tests.rs` (`FakeClient` gains them)

**Interfaces:**
```rust
// parts.rs
pub trait PartsClient: Sync {
    // ... part 2 methods unchanged ...
    /// Config files this client's config parts may edit (undo refuses any other file).
    fn config_files(&self, home: &Path) -> Vec<PathBuf>;
    /// One server; `root` is the absolute store path. Default: Skip { NotYet }.
    fn mcp(&self, home: &Path, plugin: &str, def: &McpDef, root: &str) -> ConfigTranslation;
    /// One event of the client's hook source; default: every event Skip { NotYet }.
    fn hooks(&self, home: &Path, desc: &PluginDescription, root: &str) -> Vec<(String /*event*/, ConfigTranslation, Vec<String> /*commands as written, for disclosure*/)>;
}
// PlanCtx gains: pub store_root: Option<&'a Path> // the real store path (None in tests that do not care: "/plugin-store")

// config_parts.rs (engine)
pub struct ConfigCtx<'a> { pub home: &'a Path, pub hooks: &'a ConfigHooks }
pub struct ConfigHooks { pub after_edit: Box<dyn Fn(usize) -> StepHook> } // ConfigHooks::real()
pub fn apply_config(ctx: &ConfigCtx, spec: &dyn PartsClient, plan: &ClientPlan, outs: &[(PartPlan, ConfigTranslation)],
                    rec: &mut ClientRecord, ledger: &mut CreatedLedger,
                    save: &mut dyn FnMut(&ClientRecord, &CreatedLedger) -> anyhow::Result<()>) -> Result<(), ApplyError>;
pub fn remove_config(home: &Path, spec: &dyn PartsClient, plugin: &str, rec: &mut ClientRecord, ledger: &mut CreatedLedger,
                     set_aside: &mut Vec<String>) -> Result<(), String>;
pub fn set_config_enabled(home: &Path, spec: &dyn PartsClient, rec: &mut ClientRecord, ledger: &mut CreatedLedger, on: bool)
    -> Result<Vec<String> /* parts left off because their name is taken now */, String>;
pub fn update_config_deferred(...) -> Result<ConfigUndo, String>;  // same shape as part 2's update_parts_deferred / UpdateUndo
```
Rules:
- **Planner** (in `PartsPlanner::plan`, after commands and agents): for each `mcp_defs` entry, `spec.mcp(...)`: `Write` → clash checks (Decision 11, plus the plugin's own claims under key `mcp:<key>`) → `PartPlan { kind: mcp_server, delivery: config, key, path: masked file, losses }` and `starts_mcp.push({name: key, command: <McpPart.command>})`; else `skipped` with reason, `key` and `path` when known. For each `spec.hooks(...)` event: `delivery: config`, `name` = event, `path`, losses; `runs_hooks.push({event, commands})`. A config file that cannot be read safely (`json_edit`/`toml_block` refusal) turns every config part of that client into `skipped/config_unusable` with the error message as note (Decision 12). Files Scenery wrote earlier for this plugin (the record's edits, `off` ones included) are its own, never a clash. Summary rules unchanged (config parts count as delivered).
- **Apply** (after `apply_parts`, same client, same `save`): group the outputs by file; per file, in plan order: push each `ConfigEdit { written: false }` into `rec.edits` and `save`, then perform the file's edits (JSON: one `edit_file` per edit; TOML: one `append` of one block holding every table of this plugin), set `written: true` and `save`, then `after_edit(i)`. An `Exists` at write time (the user added it meanwhile) drops that edit and makes the part `skipped/name_taken`, not a failure. Any other error undoes every edit of this client (reverse order, `confirmed = false` semantics for unwritten ones) and the files, and returns `Failed`. A file the edit created goes into `ledger.files`, a blank file into `ledger.blanks`, a JSON parent into `ledger.members` (Cursor's `version` into `ledger.seeded_version`).
- **Remove**: each edit in reverse order, refusing a file not in `config_files`: `InsertMember` → value equal (or equal to `next`) → `Remove`; differing and `written` → `set_aside_bytes(<plugin>-<client>-mcp-<key>, "<key>.json", {"<key>": value})` then `Remove`; differing and not written → left alone; absent → done. `AppendElement` → `RemoveElement` of the equal (or `next`) element; none equal and `written` → the element whose commands contain the store path is set aside (`hook-<event>.json`) and removed; none → done. `TomlBlock` → `toml_block::remove`. Then ledger parents, `version` seed and files, as `claude.rs` `undo_edit` does (moved here and shared, keyed by the client's ledger). `off` edits are already out of the file: they are only dropped from the record.
- **Turn off**: remove each edit (as above, but nothing is dropped from the record) and set `off: true`. **Turn on**: for each `off` edit, clash-check its key or element and re-apply; a key the user took meanwhile stays `off` and is named in the result (the plugin counts as on), the same rule as part 2's parked files; Update and Finish install are refused while any edit is stuck off ("Turn it on first", existing message).
- **Update**: compute the new outputs; record `next` on each kept edit and new edits as `written: false`, `save`; then per file: JSON `Replace` (when the current value equals the old one; an edited one is set aside first), `Insert` new, `Remove` dropped; TOML: one write that cuts the old block and appends the new one (verified as both steps); on failure every file goes back to its old entries (`ConfigUndo::rollback`), on success `commit` clears `next`.

- [ ] **Step 1: Write the failing tests** in `config_parts_tests.rs` (temp home; `FakeClient` writing MCP members to `~/.fake/mcp.json`, hook elements to `~/.fake/hooks.json`, and a TOML table to `~/.fake/config.toml`):
```rust
#[test] fn plan_lists_config_parts_with_key_path_and_disclosure() { /* starts_mcp [{name:"w-lint", command:"npx -y lint-mcp"}], runs_hooks [{event:"PreToolUse", commands:["echo checking"]}] */ }
#[test] fn unusable_config_skips_only_config_parts() { /* commented JSON -> mcp skipped config_unusable, command part still translated */ }
#[test] fn existing_key_is_name_taken_and_bytes_untouched() {}
#[test] fn apply_records_every_edit_before_writing() { /* save sees written:false then true */ }
#[test] fn crash_after_each_edit_is_undone() { /* after_edit(i) Crash for each i, then remove_config on the saved record -> every file byte-identical, created files gone */ }
#[test] fn key_added_by_user_between_plan_and_write_becomes_name_taken() {}
#[test] fn failure_undoes_this_clients_edits_and_files() {}
#[test] fn remove_sets_aside_edited_entry() { /* ~/Scenery-restored/w-fake-mcp-w-lint/w-lint.json holds the user's value; listed in set_aside */ }
#[test] fn unconfirmed_edit_with_other_value_is_left_alone() {}
#[test] fn deleted_entry_counts_as_removed() {}
#[test] fn turn_off_takes_out_and_turn_on_puts_back() { /* files byte-identical to the pre-install bytes while off */ }
#[test] fn turn_on_with_key_taken_keeps_it_off_and_names_it() {}
#[test] fn update_replaces_changed_adds_new_removes_dropped() {}
#[test] fn update_failure_restores_old_entries_in_every_file() {}
#[test] fn undo_refuses_a_file_the_client_does_not_list() {}
```
- [ ] **Step 2: Run to verify they fail** — `cargo test -p scenery-daemon --lib market::adapters::config_parts market::adapters::parts` → FAIL.
- [ ] **Step 3: Implement.** No real client returns anything but `NotYet` yet, so plans for Codex, Cursor and Gemini are unchanged.
- [ ] **Step 4: Run to verify they pass** — `cargo test -p scenery-daemon --lib market:: managed_paths::local` → PASS.
- [ ] **Step 5: Commit** — `git add crates/scenery-daemon && git commit -m "market: config engine for plugin MCP servers and hooks: plan, apply, remove, turn off and on, update"`

---

### Task 4: Codex spec: MCP servers in `config.toml`, hooks in `hooks.json`

**Files:** Modify `crates/scenery-daemon/src/market/adapters/codex.rs`, `codex_tests.rs`.

**Interfaces:**
```rust
// codex.rs — doc comment adds, "checked 2026-12-07":
//   https://learn.chatgpt.com/docs/extend/mcp?surface=cli
//   https://learn.chatgpt.com/codex/hooks.md
pub fn codex_mcp(home: &Path, plugin: &str, def: &McpDef, root: &str) -> ConfigTranslation;
pub fn codex_hooks(home: &Path, desc: &PluginDescription, root: &str) -> Vec<(String, ConfigTranslation, Vec<String>)>;
// config_files: ~/.codex/config.toml, ~/.codex/hooks.json
```
- **MCP** → table `["mcp_servers", <key>]` in `~/.codex/config.toml`. Stdio (`command` present, `type` absent or `stdio`): `command`, `args` (each `argv_root`), `cwd`, `env` (values `argv_root`; an entry `"N": "${N}"` goes to `env_vars = ["N"]` instead). Remote `type: "http"` (or `url` without `type`): `url`, `headers` → `http_headers`. `type: "sse"` or `"ws"` → `skipped/no_client_support` (note "Codex documents streamable HTTP only"). `headersHelper`, `oauth` and any other key → loss `other_settings` (detail lists keys). Variables per Decision 8 (Codex: any `${NAME}` beyond the forwarded env form → `skipped/variables`). Exact block bytes pinned by `codex_contract_mcp_block`.
- **Hooks** → `~/.codex/hooks.json` `["hooks", <Event>]`: per matcher group, an `AppendElement` of `{"matcher"?, "hooks": [{"type": "command", "command": <shell_root>, "timeout"?}]}` (or `InsertMember` of `[group]` when the event array is absent; the file and `hooks` object are created when absent). Source: the Codex hook source when the plugin ships one (Decision 5), else the Claude one. Skips and losses exactly as Decision 5; `features.hooks = false` or an inline `[hooks]` table in `config.toml` → every hook `skipped/client_settings` (note names which). The hook-file keys `description` and `modules` are not carried (loss `other_settings` detail `modules` when present).
- `name_taken`: MCP `toml_block::taken(["mcp_servers", key])`; hooks never clash (they are appended).

- [ ] **Step 1: Re-check the docs** (both URLs). If `[mcp_servers.<name>]`, `env_vars`, `~/.codex/hooks.json`, the handler shape or the event list are no longer stated, stop and report: that kind ships `skipped/not_yet` and the board card records why. Update `CODEX_HOOK_EVENTS` from the page.
- [ ] **Step 2: Write the failing tests** in `codex_tests.rs`:
```rust
#[test] fn codex_contract_mcp_block() { /* supermemory-shaped server: exact block bytes; toml_edit parse -> command, args[0] == store + "/hooks/mcp-proxy.js" */ }
#[test] fn env_reference_becomes_env_vars_and_others_skip() {}
#[test] fn plugin_data_variable_skips_the_server() {}
#[test] fn sse_server_is_not_supported() {}
#[test] fn codex_mcp_name_taken_by_header_or_dotted_key() {}
#[test] fn codex_contract_hooks_json() { /* exact bytes of a created ~/.codex/hooks.json for SessionStart + PreToolUse(Bash) */ }
#[test] fn hook_command_root_is_quoted() { /* node "${CLAUDE_PLUGIN_ROOT}/a.js" and unquoted forms */ }
#[test] fn unknown_event_prompt_type_and_exec_form_are_skipped() {}
#[test] fn async_is_dropped_with_other_settings_loss() {}
#[test] fn matcher_naming_missing_tools_is_a_loss() { /* "Read|Grep" -> hook_matcher detail "Read, Grep"; "Bash" -> none */ }
#[test] fn codex_manifest_hooks_win_and_empty_means_none() {}
#[test] fn hooks_off_in_config_or_inline_hooks_skip_client_settings() {}
```
- [ ] **Step 3: Run to verify they fail** — `cargo test -p scenery-daemon --lib market::adapters::codex` → FAIL.
- [ ] **Step 4: Implement**; run the same command, then `cargo test -p scenery-daemon --lib market::` → PASS (update part 2 plan tests whose Codex hooks/MCP were `not_yet`).
- [ ] **Step 5: Commit** — `git add crates/scenery-daemon && git commit -m "market: Codex parts: plugin MCP servers as a marked config.toml block, Claude-format hooks in ~/.codex/hooks.json (docs checked 2026-12-07)"`

---

### Task 5: Cursor and Gemini CLI specs: MCP servers, Cursor hook files

**Files:** Modify `market/adapters/cursor.rs`, `cursor_tests.rs`, `gemini.rs`, `gemini_tests.rs`.

**Interfaces:**
```rust
// cursor.rs — doc comment adds, "checked 2026-12-07":
//   https://docs.grok.com/build/agents-window/mcp
//   https://docs.grok.com/build/agents-window/hooks
//   https://docs.grok.com/build/agents-window/reference/plugins.md
pub fn cursor_mcp(..) -> ConfigTranslation;   // ~/.cursor/mcp.json ["mcpServers", key]
pub fn cursor_hooks(..) -> Vec<(String, ConfigTranslation, Vec<String>)>; // ~/.cursor/hooks.json ["hooks", event]
// gemini.rs — doc comment adds, "checked 2026-12-07":
//   https://raw.githubusercontent.com/google-gemini/gemini-cli/main/docs/tools/mcp-server.md
//   https://raw.githubusercontent.com/google-gemini/gemini-cli/main/docs/reference/configuration.md
//   https://raw.githubusercontent.com/google-gemini/gemini-cli/main/docs/extensions/reference.md
pub fn gemini_mcp(..) -> ConfigTranslation;   // ~/.gemini/settings.json ["mcpServers", key]
// gemini hooks: the trait default (every event skipped not_yet, note "Gemini's hook file for extensions is not documented yet")
```
- **Cursor MCP**: stdio → `{"type": "stdio", "command", "args", "env"}`; remote → `{"url", "headers"}`; `${NAME}` → `${env:NAME}` (Decision 8); `cwd` and other keys → loss `other_settings`. Created file: `{"mcpServers": {...}}` (2-space, final newline, mode 0600).
- **Cursor hooks** (Decision 6): entries written as the Cursor file has them (`command`, `matcher`, `timeout`, `type` only when `command`, `loop_limit`, `failClosed`); `${CURSOR_PLUGIN_ROOT}`/`${CLAUDE_PLUGIN_ROOT}` via `shell_root`; a leading `./` word → quoted absolute store path; other relative paths → `skipped/relative_path`; `type: "prompt"` → `skipped/no_client_support`; no Cursor hook file → every hook `skipped/no_hook_file`. Created file: `{"version": 1, "hooks": {...}}` with `version` in `ledger.seeded_version`; an existing file without `version` gets none added.
- **Gemini MCP**: stdio → `command`, `args`, `env`, `cwd`; `type: "http"` → `httpUrl`; `type: "sse"` → `url`; `headers`; never `trust`; variables kept except Decision 8's blocked ones; a lone `$` → loss `gemini_syntax`; `mcp.allowed` without the key or `mcp.excluded` with it → `skipped/client_settings`.
- `name_taken`: key is a member of `mcpServers` (any value).

- [ ] **Step 1: Re-check the docs** (six URLs). If a file, field or event is no longer stated, stop and report; that kind ships `skipped/not_yet`. Update `CURSOR_HOOK_EVENTS` from the page.
- [ ] **Step 2: Write the failing tests**: Cursor `cursor_contract_mcp_member` (exact bytes inserted into a user `mcp.json` with two servers, then removed byte-exact), `env_variables_become_env_form`, `cursor_mcp_name_taken_by_user_server`, `cursor_contract_hooks_from_cursor_manifest` (superpowers shape: `./hooks/run-hook.cmd session-start` → quoted store path), `claude_only_hook_file_gives_no_hook_file`, `relative_path_in_hook_is_skipped`, `created_hooks_file_has_version_and_goes_with_the_plugin`; Gemini `gemini_contract_mcp_member`, `http_and_sse_map_to_httpurl_and_url`, `trust_is_never_written`, `dollar_in_arg_is_a_gemini_syntax_loss`, `allowed_list_without_key_skips_client_settings`, `gemini_hooks_are_not_supported_yet`, `commented_settings_skip_config_unusable`.
- [ ] **Step 3: Run to verify they fail** — `cargo test -p scenery-daemon --lib market::adapters::cursor market::adapters::gemini` → FAIL.
- [ ] **Step 4: Implement**; run `cargo test -p scenery-daemon --lib market::` → PASS.
- [ ] **Step 5: Commit** — `git add crates/scenery-daemon && git commit -m "market: Cursor and Gemini CLI parts: plugin MCP servers in their config files, Cursor hooks from a Cursor hook file (docs checked 2026-12-07)"`

---

### Task 6: Orchestrator: install, uninstall, update, Turn off / on, recovery, restore, Finish install

**Files:**
- Modify: `crates/scenery-daemon/src/managed_paths/local/market_plugin.rs`, `market_plugin_tests.rs`, `restore.rs`, `restore_tests.rs`
- Modify: `crates/scenery-cli/src/market.rs` (`PlanCtx.store_root`), `market_tests.rs`

**Interfaces (behaviour; reuses Task 3 functions):**
- **Install**: `apply_config` right after `apply_parts` for each parts client, inside the same `Adding.clients` window; the store is written before the first parts client that gets any command, agent, server or hook (Decision 10). A config failure fails that client only (its files undone too). `ClientResult.delivered` and the record's `delivered` include config parts.
- **Uninstall / restore**: `remove_config` before `remove_parts` for each parts client (reverse `ClientId::ALL`); `set_aside` paths listed in the result and in restore's `set_aside`; a `VerifyFailed` TOML removal fails that client with the message naming the table and keeps its record so a re-run finishes it; the client ledger row is settled as today.
- **Update**: `update_config_deferred` inside part 2's all-or-nothing parts group (Codex, Cursor and Gemini roll back together with the store).
- **Turn off / on**: `set_config_enabled` beside `set_parts_enabled`; stuck-off parts named like stuck parked files; `partly_turned_off` also true while any edit is `off` on a plugin that reads on.
- **Recovery** (`undo_in_flight`, `recover_for_restore`): a client in `adding` gets `remove_config` from its saved record (unconfirmed edits by the equal-value rule), then `remove_parts`.
- **Finish install** (`missing_clients_with`): a present parts client whose record has no config edit while a fresh plan now delivers a config part counts as missing (same rule as part 2 Decision 7, no migration code).
- Results and plan JSON keep schema 1: new fields (`key`, delivery `config`, new reasons) are additive.

- [ ] **Step 1: Write the failing tests** (the proof fixture repo's plugin gains `.mcp.json` `{"mcpServers": {"proof-mcp": {"command": "node", "args": ["${CLAUDE_PLUGIN_ROOT}/srv.js"], "env": {"TOKEN": "${TOKEN}"}}}}` and `hooks/hooks.json` with `SessionStart` + `PreToolUse` (`Read|Bash`) commands using `"${CLAUDE_PLUGIN_ROOT}"`):
```rust
// market_plugin_tests.rs (home with ~/.claude, ~/.codex, ~/.cursor, ~/.gemini; user configs with their own servers)
#[test] fn install_writes_mcp_entries_and_codex_hooks() { /* codex block + hooks.json, cursor member, gemini member; cursor/gemini hooks skipped (no_hook_file / not_yet); user servers untouched */ }
#[test] fn uninstall_leaves_every_config_byte_identical() { /* compare each file's bytes before install and after uninstall; created files gone */ }
#[test] fn config_failure_fails_that_client_only() { /* injected failure on gemini: codex and cursor installed, gemini nothing left */ }
#[test] fn crash_between_codex_files_is_undone_by_next_command() {}
#[test] fn crash_mid_update_restores_old_entries() {}
#[test] fn turn_off_removes_entries_and_turn_on_restores_them() {}
#[test] fn turn_on_with_server_name_taken_meanwhile_keeps_it_off() {}
#[test] fn update_changes_server_args_and_keeps_edited_entry_aside() {}
#[test] fn parts_record_without_config_is_missing_and_finish_install_adds_it() {}
#[test] fn toml_removal_that_cannot_be_verified_keeps_the_record() {}
// restore_tests.rs
#[test] fn restore_reverses_every_config_edit_and_sets_aside_edited() {}
#[test] fn restore_of_disabled_plugin_drops_off_edits_without_touching_files() {}
// market_tests.rs (CLI)
#[test] fn plan_json_shows_mcp_and_hooks_per_client() { /* codex parts: mcp_server delivery "config" key "proof-mcp" path "~/.codex/config.toml"; starts_mcp[0].command "node ${CLAUDE_PLUGIN_ROOT}/srv.js"; hook PreToolUse losses[0].code "hook_matcher" detail "Read" */ }
```
- [ ] **Step 2: Run to verify they fail** — `cargo test -p scenery-daemon --lib managed_paths::local::market_plugin managed_paths::local::restore && cargo test -p scenery-cli market` → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to verify they pass** — `cargo test -p scenery-daemon --lib managed_paths::local market:: && cargo test -p scenery-cli market local && cargo test -p scenery-cli --test local_footprint --test market_footprint` → PASS.
- [ ] **Step 5: Commit** — `git add crates && git commit -m "market: install, update, remove, turn off and restore plugin MCP servers and hooks in Codex, Cursor and Gemini CLI"`

---

### Task 7: Inventory, discoveries, check, app fixtures, CLAUDE.md

**Files:**
- Modify: `crates/scenery-daemon/src/managed_paths/inventory.rs`, `inventory_tests.rs`, `mcp_discovery.rs` (+ its tests), `local/market_plugin.rs` (`market_owned_config_entries`, `live_trees`)
- Modify: `crates/scenery-cli/tests/app_contract.rs`; create `apps/macos/Fixtures/runner/market-plan-config.json`, `market-install-plugin-config.json`, `inventory-market-plugin-config.json`; regenerate the other `market-*`/`inventory-market*` fixtures
- Modify: runner `CLAUDE.md` (new section "Cross-client plugins, part 3 (MCP servers and hooks)")

**Interfaces:**
```rust
// market_plugin.rs
/// (config file, MCP key) of every MCP edit in any market_plugin record, `pending`, `adding` and `off` ones included. Read-only.
pub fn market_owned_config_entries(conn: &Connection) -> Vec<(PathBuf, String)>;
```
- `mcp_discovery::collect_mcp_entries` skips an entry whose `(config_path, key)` is owned, in both the inventory and the discoveries view, so it is never an MCP row and never reported to a paid backend. `scenery local disable mcp:<client>:<key>` still answers `paid_only` (unchanged).
- The plugin item's `clients[].delivered` lists config parts (with `key`, `path`); `live_trees` adds each live entry (read from the file now: JSON member, hook element, TOML table) so `content_hash` covers its canonical JSON and `check` runs `check_tool_text` on its command line (labels `mcp <client> <key>`, `hook <client> <event>`), the same MCP rules `check_command` runs on any MCP row. A missing entry reads as changed, not checked. Off entries are not read (the hash is computed from the recorded values, so it is the same on and off).
- Fixtures: `plugins_tarball`'s `hooky` plugin (already `PreToolUse` `Bash` hook + `tidy` MCP) gains a second hook event `Notification` (Codex skips it, `no_client_support`) and the `tidy` server gains `"env": {"TIDY_TOKEN": "${TIDY_TOKEN}"}`. Home with `~/.claude`, `~/.codex` (user `config.toml` with `model = "x"` and `[mcp_servers.tidy-user]`), `~/.cursor` (user `mcp.json` with `mcpServers.hooky-tidy`, the clash), `~/.gemini` (user `settings.json` with a theme):

| file | argv | exit |
|---|---|---|
| `market-plan-config.json` | `market plan market:…:plugin:hooky --json` | 0 |
| `market-install-plugin-config.json` | `market install market:…:plugin:hooky --json --accept-findings` | 0 |
| `inventory-market-plugin-config.json` | `inventory --json` | 0 |
| (not saved) | `local restore --json` → every config file byte-identical to before | 0 |

- [ ] **Step 1: Write the failing tests**: `inventory_tests.rs` `plugin_mcp_entries_are_not_listed_separately`, `plugin_config_entries_count_in_hash_and_check`, `edited_entry_changes_the_plugin_hash`; `mcp_discovery` `discoveries_never_report_plugin_mcp_entries`; `app_contract.rs` asserts: plan codex `starts_mcp[0].name == "hooky-tidy"`, codex hook `Notification` `skipped`/`no_client_support`, cursor mcp part `skipped`/`name_taken` key `hooky-tidy`, cursor hook `skipped`/`no_hook_file`, gemini hook `skipped`/`not_yet`; install result codex `partial`; inventory has no `mcp:*:hooky-tidy` row from the plugin (the user's Cursor one is still listed) and `paid_only` on every MCP row; after restore every config file's bytes equal the originals.
- [ ] **Step 2: Run to verify they fail** — `cargo test -p scenery-daemon --lib inventory mcp_discovery && cargo test -p scenery-cli --test app_contract` → FAIL.
- [ ] **Step 3: Implement**; regenerate with `SCENERY_UPDATE_APP_FIXTURES=1 cargo test -p scenery-cli --test app_contract`, review the diff (existing fixtures change only where `hooky`'s new parts and hash appear and Codex, Cursor, Gemini config parts replace `not_yet`); write the `CLAUDE.md` section (files per client, key rule, the TOML block and its edge rules, variables, Codex and Cursor hook rules, Gemini hooks not yet, set-aside naming, Turn off, inventory and discoveries folding, the docs URLs and date, Decisions 1-12 one line each); in "Cross-client plugins, part 2" change "Hooks and MCP servers stay skipped / not_yet (part 3)" to point at part 3.
- [ ] **Step 4: Run to verify they pass** — `cargo test -p scenery-daemon --lib && cargo test -p scenery-cli && cargo test -p scenery-core --lib && cargo clippy --all-targets -- -D warnings && cargo fmt --check` → PASS.
- [ ] **Step 5: Commit** — `git add crates apps/macos/Fixtures/runner CLAUDE.md && git commit -m "market: plugin MCP entries folded into the plugin in inventory and discoveries, app fixtures for MCP servers and hooks"`

---

### Task 8: App: config parts on the card, the result and the installed page

**Files:**
- Modify: `apps/macos/Sources/SceneryKit/Models/PluginPlan.swift`, `Market/PluginCardPresentation.swift`, `Copy.swift`; `apps/macos/Sources/SceneryApp/Views/Market/ClientLinesView.swift`, `Snapshot/SnapshotRenderer.swift`
- Test: `apps/macos/Tests/SceneryKitTests/PluginPlanTests.swift`, `CopyTests`

**Interfaces:**
```swift
// PartPlan gains: key: String? (decodes missing as nil)
// deliveredLines: delivery "config" -> DeliveredPart(kind: kindSingular(p.kind), name: p.key ?? p.name, path: p.path, losses: ...)
// disclosures(for:) unchanged (runs_hooks and starts_mcp are now filled for parts clients); for client .codex with hooks
//   it appends one line Copy.text(.planCodexHookReview)
```
- Copy keys (exact text): `partConfigMcp` "MCP server %@: %@" (key, file), `partConfigHook` "Hook %@: %@" (event, file), `partConfigUnusable` "%@: Scenery cannot change %@ safely, so it is not added", `partClientSettings` "%@: your settings for this client keep it from running, so it is not added", `partVariables` "%@: it uses settings this client cannot fill in, so it is not added", `partNoHookFile` "Hooks: the plugin has no hook file for this client", `partNotForThisClient` "%@: the plugin leaves it out for this client", `partRelativePath` "%@: its command uses a path inside the plugin that this client cannot find", `lossHookMatcher` "It never runs for these tools, which this client does not have: %@", `planCodexHookReview` "Codex asks you to review new hooks before they run". `lossOtherSettings` and `lossGeminiSyntax` reused (their detail is shown).
- `name_taken` for an MCP part reads `partNameTaken` with the key ("supermemory: you already have one with this name; Scenery leaves it as it is", existing key). Skip reasons this app does not know keep falling back to the runner's note.
- Views: no new controls; `ClientLinesView` already shows `disclosures` above Install (orange, never green) and `delivered` lines. Snapshot scenarios `market-detail-plugin-card-config`, `market-detail-plugin-results-config`, `detail-installed-market-plugin-config` from the three Task 7 fixtures.

- [ ] **Step 1: Write the failing tests**: `config_plan_fixture_decodes` (`market-plan-config.json`: codex has a disclosure headline "Starts 1 MCP server" and a line naming `hooky-tidy`), `codex_hooks_add_the_review_line`, `config_delivered_lines_name_key_and_file`, `mcp_name_taken_names_the_key`, `no_hook_file_and_not_yet_hooks_are_quiet_skip_lines`, `installed_page_lists_config_parts` (`inventory-market-plugin-config.json`), `old_fixtures_still_decode_without_key`; add every new key to `CopyTests`; register the three snapshot scenarios.
- [ ] **Step 2: Run to verify they fail** — `cd apps/macos && scripts/test.sh --filter "PluginPlan|Copy"` → FAIL to build.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Verify** — `cd apps/macos && scripts/test.sh && scripts/snapshots.sh "$TMPDIR/scn-snaps"`; review the new PNGs at minimum width (long store paths in commands wrap, the disclosure stays above Install, nothing green).
- [ ] **Step 5: Commit** — `git add apps/macos && git commit -m "app: show the MCP servers and hooks each client gets from a plugin, names left alone and what is not supported"`

---

### Controller step (not an implementer task)

After Task 8, in a throwaway `HOME` on the dev Mac (never the real home, no client run): make `~/.claude`, `~/.codex`, `~/.cursor`, `~/.gemini`, put a user `config.toml` (`model = "x"` plus one `[mcp_servers.mine]`), a user `mcp.json` and a user `settings.json` in them and keep their SHA-256s. Then:

1. `market add supermemoryai/claude-supermemory` (65 files; plugin `supermemory` in `./plugin`: `.mcp.json` server `supermemory` = `node ${CLAUDE_PLUGIN_ROOT}/hooks/mcp-proxy.js https://mcp.supermemory.ai/mcp`, Claude hooks `SessionStart`, `UserPromptSubmit`, `PreToolUse` (`mcp__.*supermemory.*`), `Stop` (`async: true`), a hook `modules` entry, commands and an agent). `market plan --json`: expect Codex MCP `supermemory` in `config.toml` and four hooks in `hooks.json` (`Stop` with loss `other_settings` detail `async`), Cursor and Gemini MCP members, Cursor hooks `no_hook_file`, Gemini hooks `not_yet`.
2. `market install --json`, read `~/.codex/config.toml`, `~/.codex/hooks.json`, `~/.cursor/mcp.json`, `~/.gemini/settings.json` by eye against the docs examples above; check the user's bytes are an exact prefix of `config.toml` and that the store path in each command is one word.
3. `market add obra/superpowers` and install `superpowers`: Cursor gets `sessionStart` from `hooks/hooks-cursor.json` with the absolute, quoted store path; Codex hooks `not_for_this_client` (its Codex manifest sets `"hooks": {}`); Gemini hooks `not_yet`; no MCP servers.
4. `local disable` then `local enable` for both plugins (config files byte-identical to the user's originals while off), `inventory --json` (no `mcp:*:supermemory` row), `local restore --json`, then compare the three user files' SHA-256s to the originals and `find "$HOME" -newer <marker>` shows nothing left.

Record the result on the board card. Seeing the servers start and the hooks fire in the real clients is design build step 5.
