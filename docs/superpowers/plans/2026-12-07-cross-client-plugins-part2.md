# One Plugin, Every Client, Part 2 (commands and subagents for Codex, Cursor, Gemini CLI) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** In free mode, a plugin's **commands and subagents** reach Codex, Cursor and Gemini CLI as files in each client's documented user folder (translated where the client's format differs), every translation loss is fixed in code and shown in the plan, the result and the installed page, a name the user already has is left alone and reported, and uninstall, update, Turn off / on and Restore original setup remove exactly what was written.

**Architecture:** One generic "parts" engine (`market/adapters/parts.rs`) plans, writes, parks, swaps and removes per-client files; each client is a small `PartsClient` spec (`codex.rs`, `cursor.rs`, `gemini.rs`) that says where a part goes, whether its name is taken, and how a Claude command or agent file translates (pure functions in `translate.rs`, the same call at plan time and at write time, so the plan's losses are the written losses). The plugin's files are kept once in `<data>/market/plugins/<marketplace>/<name>/` (the "plugin store"), and `${CLAUDE_PLUGIN_ROOT}` is rewritten to that absolute path. Parts clients get a `ClientRecord` with `delivery: parts`, every written path with its hash, and the parts delivered with their losses; the orchestrator `managed_paths/local/market_plugin.rs` runs them beside Claude Code native and the shared skills, under the same lock, recovery and restore.

**Tech Stack:** Rust (`scenery-daemon`, `scenery-cli`, `scenery-manifest`; existing `toml_edit` 0.25, workspace `serde_yaml` (= `serde_norway`) added to `scenery-daemon`, `tempfile`, `mockito`), Swift 5 SwiftPM `apps/macos`. No client binary is run, by code or by hand.

**Spec:** `docs/superpowers/specs/2026-12-06-cross-client-plugins-design.md`, build order step 3, file-shaped parts only. Builds on `docs/superpowers/plans/2026-12-06-cross-client-plugins-part1.md` (merged; runner `CLAUDE.md` "Cross-client plugins (free mode, phase 2 part 1)"). **Part 3 (later plan):** MCP server entries (`config.toml` `[mcp_servers.*]`, `~/.cursor/mcp.json`, `~/.gemini/settings.json`) and hooks: config-file edits, TOML editing. They stay `skipped`/`not_yet` here.

## Owner ruling replacing the proof gate (2026-12-07)

The design gates each adapter on a live proof. The owner relaxed it: "as long as they land in the right path for those clients we can assume they will work for now." So each client's gate is its **official documentation**, checked on 2026-12-07 while writing this plan and recorded below; each client task re-reads the cited pages first, pins paths and formats in a contract test, and cites the URL and date in a code comment. Anything the documentation does not confirm ships as "skipped, not supported yet" or as a named loss, never as a guess. The live proof stays design build step 5.

### What the documentation confirms (checked 2026-12-07)

**Codex** (developers.openai.com now redirects to learn.chatgpt.com)
- Subagents: <https://learn.chatgpt.com/docs/agent-configuration/subagents.md> (from `https://developers.openai.com/codex/subagents`). "add standalone TOML files under `~/.codex/agents/` for personal agents"; "Each file defines one custom agent"; required `name`, `description`, `developer_instructions`; optional `model`, `model_reasoning_effort`, …; "set supported feature keys to `false`: `features.shell_tool`, …"; "`sandbox_mode`, `approval_policy`, `model_provider`, and `mcp_servers`, don't override the parent configuration"; no tool allow-list field; "the `name` field is the source of truth" (file name is convention). Enabled by default (`agents.enabled` defaults to `true`).
- Skills: <https://learn.chatgpt.com/docs/build-skills> (from `https://developers.openai.com/codex/skills`). User skills are `$HOME/.agents/skills`; `SKILL.md` needs `name` and `description`; invoked explicitly with `/skills` or `$name`; `agents/openai.yaml` `policy: allow_implicit_invocation: false` stops implicit use. `~/.codex/skills` and `~/.codex/prompts` are not mentioned.
- Not confirmed: any rule for agent `name` characters; slash commands for user files (none documented, hence commands become skills).

**Cursor** (cursor.com/docs now 308-redirects to docs.grok.com/build; the pages call the product "Grok Build" but keep the `.cursor/` paths)
- Subagents: <https://docs.grok.com/build/agents-window/subagents> (from `https://cursor.com/docs/subagents`). User level `~/.cursor/agents/` ("Editor, for every project you open, and self-hosted workers"); the legacy `cursor-agent` CLI and Cloud Agents do not read home-folder subagents; `~/.claude/agents/` is also read ("Claude compatibility") and "`.cursor/` takes precedence over `.claude/`"; markdown with YAML frontmatter `name` (defaults to the file name), `description`, `model` (default `inherit`), `readonly`, `is_background`; no `tools` field.
- Commands and skills: <https://docs.grok.com/build/agents-window/customize-cursor> and <https://docs.grok.com/build/agents-window/skills>. `~/.cursor/commands/`: "Reusable prompts you invoke with `/` in Agent chat. Commands are markdown files" (editor and legacy CLI). `~/.agents/skills/` and `~/.cursor/skills/` are user skill folders read by the editor.
- Not confirmed: command frontmatter, argument passing (`$ARGUMENTS`), how the `/name` is derived from the file name (assumed: the file stem), and project-level command folders. A forum report (forum.cursor.com/t/150967) says global commands were not picked up in one version.

**Gemini CLI**
- Commands: <https://raw.githubusercontent.com/google-gemini/gemini-cli/main/docs/cli/custom-commands.md> (geminicli.com/docs/cli/custom-commands). `~/.gemini/commands/`, TOML, `.toml`; `prompt` required, `description` optional; a subfolder is a namespace (`git/commit.toml` → `/git:commit`); `{{args}}` is replaced by the typed text, else the text is appended after two newlines; `!{...}` runs a shell command after confirmation; `@{...}` embeds a file.
- Subagents: <https://raw.githubusercontent.com/google-gemini/gemini-cli/main/docs/core/subagents.md> (geminicli.com/docs/core/subagents). `~/.gemini/agents/*.md`, must start with YAML frontmatter; `name` required, "Only lowercase letters, numbers, hyphens, and underscores"; `description` required; `tools` optional, "If omitted, it inherits all tools"; `model` defaults to `inherit`; "Subagents are enabled by default".
- Tool names: <https://raw.githubusercontent.com/google-gemini/gemini-cli/main/docs/reference/tools.md>: `run_shell_command`, `glob`, `grep_search`, `list_directory`, `read_file`, `read_many_files`, `replace`, `write_file`, `ask_user`, `write_todos`, `google_web_search`, `web_fetch`, ….
- Not confirmed: behaviour of an empty `tools: []` (so it is never written).

## Decisions this plan makes (owner may overrule)

1. **Codex commands become skills in `~/.agents/skills/<plugin>-<command>/`**, the only user skill folder Codex documents, with `agents/openai.yaml` setting `allow_implicit_invocation: false` so Codex runs it only when asked (`$<plugin>-<command>`). Other clients that read `~/.agents/skills` (Cursor, Gemini CLI, …) will also list it as a skill; Cursor then has both `/edit` and the skill. They are written only when Codex is present, are files of the Codex record (not phase 1 skill rows), and the inventory hides them like part skills.
2. **Cursor command names drop the plugin prefix** (`~/.cursor/commands/<command>.md` → `/edit`, not `/writing:edit`): the docs show no namespacing. Gemini keeps it (`~/.gemini/commands/<plugin>/<command>.toml` → `/writing:edit`, the same as Claude Code). Agents keep their own name in every client.
3. **Translated agents never get more power than declared where the client can express it.** Codex: a `tools` list without `Bash` writes `features.shell_tool = false`. Cursor: a `tools` list holding only read-only tools (`Read`, `Grep`, `Glob`, `LS`, `WebFetch`, `WebSearch`, `NotebookRead`, `TodoWrite`) writes `readonly: true`. Gemini: tools mapped; when a `tools` list maps to nothing, the agent is skipped (`no_mapped_tools`) rather than written with all tools. Where a list cannot be expressed, the loss says the agent can use every tool.
4. **Clash checks include what the client also reads.** A Cursor agent is `name_taken` if `~/.cursor/agents/<n>.md` exists, any `.md` there declares `name: <n>`, or `~/.claude/agents/<n>.md` exists (ours would shadow it, `.cursor/` takes precedence). A Codex agent is `name_taken` if `~/.codex/agents/<n>.toml` exists or any `.toml` there has `name = "<n>"`. A Gemini agent likewise with frontmatter `name`. A file another Scenery plugin wrote is a clash too.
5. **A symlinked target folder blocks that client** (`blocked: folder_unusable`, nothing written there): `~/.codex/agents`, `~/.cursor/commands`, `~/.cursor/agents`, `~/.gemini/commands`, `~/.gemini/agents`, or the client folder itself being a symlink (dotfiles setups). Nothing is ever written through a link.
6. **Turn off parks the files** in `<data>/market/parts-off/<marketplace>/<name>/<client>/` (edits kept) and Turn on moves them back; a destination taken meanwhile fails that client's Turn on with every file left parked.
7. **Upgrading an existing skills-only install:** a present client whose record is `skills_only` while the planner now says `parts` counts as missing (`missing_clients`), so the app's Finish install adds its commands and agents; no migration code.
8. **The plugin store is written whenever a parts client gets a command or agent**, even when no file names `${CLAUDE_PLUGIN_ROOT}`, so the path is stable across updates. The path contains a space (`Application Support`); a `${CLAUDE_PLUGIN_ROOT}` inside a shell line gets the `plugin_root_space` loss rather than a different folder.
9. **Gemini shell lines are translated** (`` !`cmd` `` → `!{cmd}`; Gemini asks before running) and `$ARGUMENTS` → `{{args}}`. Codex and Cursor leave both as text and report it.
10. **Cursor's skills folder is now confirmed**: the `unconfirmed` note on Cursor's shared-folder skills is removed.

## Global Constraints

- No host dependencies: shipped code writes files and runs nothing; no client binary, git or CLI, not even by hand in this plan.
- Free mode only; with a full runner every command keeps its refused result. Network only in `market add`/`refresh`.
- Nothing the user has is overwritten or deleted: a clash is `skipped`/`name_taken`; removal is hash-checked: a file or folder that no longer matches its recorded hash is moved to `~/Scenery-restored/<plugin>-<client>-<name>[-N]/` and listed in `set_aside`, never deleted.
- Each client is all-or-nothing and independent: a failure undoes that client's written files and leaves every other client's result.
- A folder Scenery creates (`~/.codex/agents`, `~/.cursor/commands`, `~/.cursor/agents`, `~/.gemini/commands`, `~/.gemini/commands/<plugin>`, `~/.gemini/agents`) goes into the client's ledger row and is removed only when empty and no record of that client is left.
- Every loss is a fixed code from `translate.rs`, shown in the plan JSON, the install result and the inventory; never "safe" or "clean"; paths `~`-masked; env values never printed.
- MCP stays a paid tier for management; MCP servers and hooks stay `skipped`/`not_yet` (part 3). LSP stays `no_client_support`.
- Tests use a throwaway `HOME` only (temp dirs; `crates/scenery-cli/tests/*_footprint.rs` keep passing); never the real home, never a client.
- `cargo test -p scenery-core` full run hangs on this Mac: use `--lib` for that crate. App fixtures are recorded only by `crates/scenery-cli/tests/app_contract.rs` (`SCENERY_UPDATE_APP_FIXTURES=1`). App tests only via `apps/macos/scripts/test.sh`; every string in `Copy`; macOS 12 floor.
- Rust: `cargo clippy --all-targets -- -D warnings` and `cargo fmt --check` clean before each commit.
- Commits on branch `cross-client-plugins-2` in worktree `../scenery-worktrees/cross-client-plugins-2` (from `main`); no Claude co-author or session trailers; never weekdays 9am–5pm ET. No runner version bump.

## Review Focus

1. **A name the user already has**: a Cursor agent with the same `name:` in a differently named file, a `~/.claude/agents/<n>.md` (Cursor reads it), a Codex agent whose file name differs but `name` matches, a Gemini command file already at the path. Expected: `skipped`/`name_taken`, bytes untouched, reported in plan and result. (Tasks 2–5 `*_name_taken_*` tests.)
2. **Translation output that does not parse**: descriptions with `"`, `:`, newlines or `'''`; bodies with `"""` or a NUL; non-UTF-8 or 1 MB+ files. Expected: TOML written with `toml_edit` and YAML with `serde_yaml`, each round-trips to the same strings; unreadable sources skipped (`unreadable`). (Task 1 `translated_files_round_trip`.)
3. **An edited part at uninstall, update and restore**: a user edits `~/.cursor/commands/edit.md` or the Codex skill folder. Expected: moved whole to `~/Scenery-restored/…`, listed in `set_aside`; the unedited ones are deleted. (Task 1 engine tests, Task 6 restore test.)
4. **Crash in the middle of a client**: the record names each path with its expected hash before the file is written. Expected: the next command removes only paths whose content still equals the expected hash; a path holding something else is set aside, never deleted. (Task 1 `crash_after_each_file_is_undone`.)
5. **Losses are complete and honest**: the plan JSON's `losses` for each part equal what the written file lacks, by construction (same translator call). Expected: every frontmatter key Scenery does not carry over appears in `other_settings`. (Task 1 `every_unhandled_key_is_a_loss`.)

---

### Task 1: Parts engine, translator core, plugin store (with a fake client)

**Files:**
- Create: `crates/scenery-daemon/src/market/adapters/parts.rs`, `parts_tests.rs`, `translate.rs`, `translate_tests.rs`
- Modify: `market/plugin.rs` (+ `plugin_tests.rs`): `command_files`, `agent_files`
- Modify: `market/adapters/mod.rs` (new types, `Delivery::Parts` use), `skills_only.rs` (Decision 10), `plan_tests.rs`
- Modify: `crates/scenery-manifest/src/skill_md.rs` (`split_frontmatter` → `pub`), `crates/scenery-daemon/Cargo.toml` (`serde_yaml = { workspace = true }`)
- Modify: `managed_paths/local/fsops.rs` (`set_aside_file`)

**Interfaces:**
```rust
// plugin.rs
pub struct FilePart { pub name: String, pub dest: String /* path inside the materialised tree */ }
// PluginDescription gains (serde default): pub command_files: Vec<FilePart>, pub agent_files: Vec<FilePart>
// filled by md_names' walk (same roots, same stems, sorted; first file wins for a repeated stem). `commands`/`agents` unchanged.

// mod.rs
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct Loss { pub code: String, #[serde(default, skip_serializing_if = "Option::is_none")] pub detail: Option<String> }
// PartPlan gains: #[serde(default, skip_serializing_if = "Vec::is_empty")] pub losses: Vec<Loss>,
//                 #[serde(default, skip_serializing_if = "Option::is_none")] pub path: Option<String> // ~-masked target
// SkipReason gains: NameTaken, InvalidName, NoMappedTools, Unreadable   ("name_taken" | "invalid_name" | "no_mapped_tools" | "unreadable")
// WrittenPath gains: #[serde(default, skip_serializing_if = "Option::is_none")] pub part: Option<String> // "command:<name>" | "agent:<name>"
// ClientRecord gains: #[serde(default, skip_serializing_if = "Vec::is_empty")] pub delivered: Vec<PartPlan>
// MarketPluginRecord gains: #[serde(default, skip_serializing_if = "Option::is_none")] pub store: Option<WrittenPath>
// PlanCtx gains: pub source: Option<&'a Path> // the plugin tree (snapshot folder or staging); None = translations not readable -> parts skipped unreadable

// translate.rs (pure)
pub struct Source<'a> { pub plugin: &'a str, pub name: &'a str, pub text: &'a str, pub plugin_root: &'a str /* absolute store path */ }
pub struct Parsed { pub front: serde_json::Map<String, Value>, pub body: String }
pub fn read_source(tree: &Path, part: &FilePart) -> Result<String, SkipReason>; // Unreadable: missing, symlink, > 1 MiB, not UTF-8, NUL
pub fn parse(text: &str) -> Parsed;                       // via scenery_manifest::skill_md::split_frontmatter + serde_yaml; bad YAML -> empty front, whole text body
pub fn rewrite_vars(body: &str, plugin_root: &str, losses: &mut Vec<Loss>) -> String; // ${CLAUDE_PLUGIN_ROOT} -> plugin_root; other ${CLAUDE_*} -> loss claude_variables; root inside a !`…` span -> loss plugin_root_space
pub fn tools_of(front: &Map<String, Value>) -> Option<Vec<String>>; // "tools"/"allowed-tools": "A, B" or ["A","B"]; None = key absent
pub fn other_settings(front: &Map<String, Value>, handled: &[&str]) -> Option<Loss>; // code other_settings, detail = sorted unhandled keys joined ", "
pub enum Output { File { path: PathBuf, bytes: Vec<u8> }, Dir { path: PathBuf, files: Vec<(String, Vec<u8>)> } }
pub enum Translation { Write { out: Output, losses: Vec<Loss> }, Skip { reason: SkipReason, note: Option<String> } }

// parts.rs
pub trait PartsClient: Sync {
    fn client(&self) -> ClientId;
    /// Folders whose symlink-ness blocks the client (Decision 5), absolute.
    fn target_dirs(&self, home: &Path, plugin: &str) -> Vec<PathBuf>;
    fn command(&self, home: &Path, src: &Source) -> Translation;  // None-able kinds return Skip{NotYet}
    fn agent(&self, home: &Path, src: &Source) -> Translation;
    fn name_taken(&self, home: &Path, out: &Output, kind: PartKind, name: &str) -> bool;
}
pub struct PartsPlanner(pub &'static dyn PartsClient);           // impl ClientPlanner
pub fn plugin_store(data_root: &Path, marketplace: &str, name: &str) -> PathBuf; // <data>/market/plugins/<m>/<name>
pub struct PartsCtx<'a> { pub home: &'a Path, pub data_root: &'a Path, pub tree: &'a Path /* staged plugin */, pub ledger: &'a CreatedLedger, pub hooks: &'a PartsHooks }
pub struct PartsHooks { pub after_file: Box<dyn Fn(usize) -> StepHook> } // PartsHooks::real()
pub fn apply_parts(ctx: &PartsCtx, spec: &dyn PartsClient, desc: &PluginDescription, plan: &ClientPlan,
                   save: &mut dyn FnMut(&ClientRecord, &CreatedLedger) -> anyhow::Result<()>) -> Result<(ClientRecord, CreatedLedger), ApplyError>;
pub fn remove_parts(home: &Path, rec: &ClientRecord, ledger: &mut CreatedLedger, set_aside: &mut Vec<String>) -> Result<(), String>;
pub fn set_parts_enabled(home: &Path, data_root: &Path, plugin_key: &str, rec: &mut ClientRecord, on: bool) -> Result<(), String>;
pub fn update_parts(ctx: &PartsCtx, spec: &dyn PartsClient, desc: &PluginDescription, plan: &ClientPlan, old: &ClientRecord,
                    scratch: &Path, set_aside: &mut Vec<String>) -> Result<(ClientRecord, CreatedLedger), String>;
pub fn write_store(data_root: &Path, marketplace: &str, name: &str, staged: &Path) -> anyhow::Result<WrittenPath>; // swap-in, tree hash
pub fn remove_store(data_root: &Path, store: &WrittenPath) -> anyhow::Result<()>;
// fsops.rs
pub(crate) fn set_aside_file(home: &Path, slug: &str, from: &Path) -> Result<PathBuf>; // claims ~/Scenery-restored/<slug>[-N]/ with create_dir, moves the file in, keeps its name
```
Rules:
- **Planner** (`PartsPlanner`): absent → `absent_plan`; a symlinked `target_dirs` entry or client folder → `blocked { reason: "folder_unusable", message: "<~path> is a link to another folder; Scenery does not write through links." }`, summary `blocked`. Else skills exactly as `SkillsOnlyPlanner`; for each `command_files`/`agent_files` entry: `read_source` (from `ctx.source`) → `spec.command|agent` → `Write` + `name_taken` → `skipped/name_taken` with `path`; `Write` → `delivery: translated`, `losses`, `path`; `Skip` → `skipped` with its reason. Hooks, MCP: `skipped/not_yet`; LSP `no_client_support`. `delivery: parts` when anything is delivered (skills, commands or agents), else `none`. Summary: `installed` when the record exists with `delivery == parts` (Decision 7); `everything` when no part is skipped; `some_parts` otherwise; `nothing_yet` when nothing is delivered.
- **Apply**: create missing target folders (each recorded in the ledger before creation); for each delivered part in plan order: refuse if the target now exists (→ that part becomes `skipped/name_taken`, not a failure); push `WrittenPath { path, kind, hash: expected, part }` into the record and `save` it, THEN write (`write_atomic`, mode 0644 files, 0755 dirs, `O_EXCL`-style create via temp + `rename` only when the target is still absent), then `after_file(i)`. Any error undoes this client's written paths (hash-checked) and created folders, returns `Failed`. The record's `delivered` = delivered `PartPlan`s, `skipped` = the rest, `status` `installed` when `skipped` is empty else `partial`.
- **Remove**: each `files` path (and each parked copy): absent → done; hash equal (`sha256` file / `tree_fingerprint_clean` dir) → delete; else `set_aside_file`/`set_aside_dir` with slug `<plugin>-<client>-<name>`; then ledger folders that are empty and no longer needed are removed.
- **Update**: build the new outputs in `scratch`; park the old files in `scratch/old-<client>/` (an edited one is set aside instead, Decision "keep the edited copy"); move new in; on failure move old back and return `Err`; dropped parts removed, new parts clash-checked.

- [ ] **Step 1: Write the failing tests**

`translate_tests.rs`:
```rust
#[test] fn parse_splits_frontmatter_and_body() {}
#[test] fn plugin_root_is_rewritten_and_other_claude_vars_are_losses() { /* "${CLAUDE_PLUGIN_ROOT}/x.sh ${CLAUDE_PLUGIN_DATA}" -> "/H/Library/Application Support/Scenery/market/plugins/scn-o-r/w/x.sh ${CLAUDE_PLUGIN_DATA}", losses [claude_variables detail "CLAUDE_PLUGIN_DATA"] */ }
#[test] fn plugin_root_inside_shell_line_is_plugin_root_space() { /* "!`${CLAUDE_PLUGIN_ROOT}/x.sh`" */ }
#[test] fn tools_accepts_string_and_list() { /* "Read, Grep" and ["Read","Grep"] -> Some(["Read","Grep"]); absent -> None */ }
#[test] fn every_unhandled_key_is_a_loss() { /* front {description, color, permissionMode} handled [description] -> other_settings "color, permissionMode" */ }
#[test] fn unreadable_sources_are_skipped() { /* symlink, 1 MiB + 1, invalid UTF-8, NUL -> Err(Unreadable) */ }
#[test] fn translated_files_round_trip() { /* run in Tasks 2-5 per client; here: helper `assert_toml_round_trip(bytes, &[(key, expected)])` and `assert_yaml_front(bytes, &[(key, expected)])` used by those tests */ }
```
`parts_tests.rs` (temp home and data root; a `FakeClient` writing `~/.fake/cmds/<n>.md` copies and `~/.fake/agents/<n>.md`):
```rust
#[test] fn plan_lists_translated_parts_with_paths_and_losses() {}
#[test] fn existing_file_is_name_taken_and_untouched() {}
#[test] fn symlinked_target_folder_blocks_the_client() {}
#[test] fn apply_writes_and_records_every_path_with_hash() {}
#[test] fn crash_after_each_file_is_undone() { /* after_file(i) Crash for each i; then remove_parts on the saved record -> home identical to before */ }
#[test] fn failure_undoes_only_this_client() {}
#[test] fn file_appearing_between_plan_and_write_becomes_name_taken() {}
#[test] fn remove_deletes_unchanged_and_sets_aside_edited() { /* edited file -> ~/Scenery-restored/w-fake-edit/edit.md listed in set_aside */ }
#[test] fn created_folders_are_removed_only_when_empty() {}
#[test] fn turn_off_parks_and_turn_on_restores_edits() {}
#[test] fn turn_on_with_destination_taken_fails_and_keeps_parked() {}
#[test] fn update_swaps_changed_removes_dropped_adds_new() {}
#[test] fn update_with_edited_file_sets_it_aside() {}
#[test] fn store_is_written_and_removed() {}
```
`plugin_tests.rs`: `command_and_agent_files_are_listed_with_dest`. `plan_tests.rs`: `cursor_shared_skills_are_no_longer_unconfirmed` (and update the old Cursor test).

- [ ] **Step 2: Run to verify they fail**
Run: `cargo test -p scenery-daemon --lib market:: && cargo test -p scenery-daemon --lib managed_paths::local::fsops`
Expected: FAIL to compile.

- [ ] **Step 3: Implement** the Interfaces and Rules. `planners()` is unchanged in this task (no real client uses the engine yet).

- [ ] **Step 4: Run to verify they pass**
Run: `cargo test -p scenery-daemon --lib market:: && cargo test -p scenery-daemon --lib managed_paths::local && cargo test -p scenery-manifest`
Expected: PASS.

- [ ] **Step 5: Commit**
```bash
git add crates/scenery-daemon crates/scenery-manifest
git commit -m "market: parts engine, translator core and plugin store for cross-client commands and agents"
```

---

### Task 2: Codex spec: commands as skills, agents as TOML

**Files:**
- Create: `crates/scenery-daemon/src/market/adapters/codex.rs`, `codex_tests.rs`
- Modify: `market/adapters/mod.rs` (`pub mod codex;`; not yet in `planners()`)

**Interfaces:**
```rust
// codex.rs — doc comment cites, with "checked 2026-12-07":
//   https://learn.chatgpt.com/docs/agent-configuration/subagents.md
//   https://learn.chatgpt.com/docs/build-skills
pub static CODEX: CodexParts;
pub const CODEX_DOCS_CHECKED: &str = "2026-12-07";
pub fn codex_command_skill(src: &Source, home: &Path) -> Translation;
pub fn codex_agent_toml(src: &Source, home: &Path) -> Translation;
```
Files and their exact shape (pinned by `codex_contract_*`):
- Command `edit` of plugin `writing` → folder `~/.agents/skills/writing-edit/` (`Output::Dir`), slug `<plugin>-<command>`; must pass phase 1's skill-name rule else `skipped/invalid_name`.
  ```
  SKILL.md:
  ---
  name: writing-edit
  description: 'Edit the text. (The /edit command of the writing plugin.)'
  ---
  <body after rewrite_vars>
  agents/openai.yaml:
  policy:
    allow_implicit_invocation: false
  ```
  Description: frontmatter `description`, else the first non-empty body line (≤ 200 chars), plus ` (The /<cmd> command of the <plugin> plugin.)`, cut to 1024 chars; YAML via `serde_yaml`.
  Losses (fixed): always `slash_name` (detail `"$writing-edit"`); `allowed-tools` → `tool_limits`; `model` → `model`; `argument-hint` or `$ARGUMENTS`/`$1`..`$9` in the body → `arguments` ("text after the name is not passed in"); `` !`…` `` → `shell_lines`; an `@path` token (`(^|\s)@[\w./~-]+`) → `file_refs`; other keys (handled: `description`, `allowed-tools`, `model`, `argument-hint`) → `other_settings`.
- Agent `reviewer` → `~/.codex/agents/reviewer.toml`, built with `toml_edit`:
  ```toml
  name = "reviewer"
  description = "Reviews a diff for bugs."
  developer_instructions = """
  <body after rewrite_vars>"""

  [features]
  shell_tool = false
  ```
  `name` = frontmatter `name`, else the file stem; must match `^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$` else `invalid_name`. `description` default `"The <name> agent of the <plugin> plugin."`. `[features] shell_tool = false` only when `tools` is set and holds no `Bash`/`Bash(...)` (Decision 3). Losses: `tools` set → `tool_list` (detail `"shell turned off"` when the feature was written, else `"can use every tool"`); `model` → `model`; other keys (handled `name`, `description`, `tools`, `model`) → `other_settings`.
- `name_taken`: command: `~/.agents/skills/<slug>` exists (any type, `symlink_metadata`); agent: target file exists, or any `~/.codex/agents/*.toml` parses with `name` equal (unparseable files ignored). `target_dirs`: `~/.codex`, `~/.codex/agents`, `~/.agents`, `~/.agents/skills`.

- [ ] **Step 1: Re-check the docs.** Fetch both cited URLs. If `~/.codex/agents/`, the three required fields, `features.shell_tool`, `$HOME/.agents/skills` or `allow_implicit_invocation` are no longer stated, stop and report: that part ships `skipped/not_yet` (change the spec to return `Skip{NotYet}`) and the board card records why.
- [ ] **Step 2: Write the failing tests** in `codex_tests.rs`:
```rust
#[test] fn codex_contract_command_skill_bytes() { /* exact SKILL.md + openai.yaml bytes above for a command with description + allowed-tools */ }
#[test] fn codex_contract_agent_toml() { /* exact bytes; toml_edit parse -> name, description, developer_instructions equal the inputs */ }
#[test] fn command_losses_are_fixed() { /* each loss code above from a minimal input; none extra */ }
#[test] fn agent_without_bash_turns_shell_off_with_bash_does_not() {}
#[test] fn agent_body_with_triple_quotes_round_trips() {}
#[test] fn invalid_names_are_skipped() {}
#[test] fn agent_name_taken_by_another_file_name_field() {}
#[test] fn command_skill_name_taken_by_existing_skill_folder() {}
```
- [ ] **Step 3: Run to verify they fail** — `cargo test -p scenery-daemon --lib market::adapters::codex` → FAIL to compile.
- [ ] **Step 4: Implement**, then run the same command → PASS.
- [ ] **Step 5: Commit**
```bash
git add crates/scenery-daemon/src/market/adapters/
git commit -m "market: Codex parts: plugin commands as skills, subagents as ~/.codex/agents TOML (docs checked 2026-12-07)"
```

---

### Task 3: Orchestrator: install, update, uninstall, Turn off / on, recovery and restore for parts clients (Codex live)

**Files:**
- Modify: `crates/scenery-daemon/src/managed_paths/local/market_plugin.rs`, `market_plugin_tests.rs`, `restore.rs`, `restore_tests.rs`
- Modify: `market/adapters/mod.rs` (`planners()`: `Codex` → `PartsPlanner(&CODEX)`)
- Modify: `crates/scenery-cli/src/market.rs` (`PlanCtx.source` = snapshot plugin folder), `market_tests.rs`

**Interfaces (behaviour; reuses Task 1 functions):**
- `MarketResult.clients[]` `ClientResult` gains `#[serde(default, skip_serializing_if = "Vec::is_empty")] pub delivered: Vec<PartPlan>`; results: `installed` (nothing skipped) or `partial`.
- **Install**: a present client with `delivery == Parts` gets its shared skills as today (it joins `place`) and then `apply_parts` (after the shared skills, before settling the row), with `Adding.clients` naming it until done; the plugin store is written once before the first parts client (`rec.store`); a parts client failure fails that client only. Shared-skill failure still fails every non-Claude client (part 1 Decision 3) and then no parts are applied.
- **Uninstall**: per client in reverse `ClientId::ALL` order: `remove_parts` for `delivery == Parts`; then part skills, marketplace, then `remove_store` when no parts record is left; per-client ledger rows `ledger:<client>` deleted when that client has no record left.
- **Update**: `update_parts` per parts client with the new plan; the store swapped first (old store kept in `plugin-tmp` until every client is done, swapped back on failure); `set_aside` paths listed in the result message.
- **Turn off / on**: `set_parts_enabled` per parts client; result per client `off`/`on`.
- **Recovery** (`undo_in_flight`, `recover_for_restore`): a parts client in `adding` is removed with `remove_parts` from its saved record; a `pending` row also removes the store.
- **Restore**: each market plugin's parts clients removed with `remove_parts` (edited files set aside and listed), store removed, ledger rows deleted, `parts-off/` removed with `market/`.
- `missing_clients`: also a present client whose record is `skills_only` while `plan` now says `parts` (Decision 7).

- [ ] **Step 1: Write the failing tests** (proof fixture repo gains `plugins/scn-proof/agents/proof-agent.md` with `tools: Read, Grep` and `commands/proof-cmd.md` with `allowed-tools` and `$ARGUMENTS`):
```rust
// market_plugin_tests.rs (home with ~/.claude and ~/.codex)
#[test] fn install_gives_codex_command_skill_and_agent() { /* ~/.agents/skills/scn-proof-proof-cmd/SKILL.md, ~/.codex/agents/proof-agent.toml; codex result partial (hooks/mcp not_yet) with delivered losses; record files carry hashes */ }
#[test] fn codex_agent_clash_is_reported_and_left_alone() {}
#[test] fn parts_failure_fails_codex_only() { /* claude-code installed, codex failed, nothing of codex left */ }
#[test] fn crash_mid_codex_is_undone_by_next_command() {}
#[test] fn uninstall_removes_parts_store_and_created_folders() { /* ~/.codex/agents removed only if Scenery made it */ }
#[test] fn uninstall_sets_aside_edited_agent() {}
#[test] fn update_changes_parts_and_keeps_edited_copy_aside() {}
#[test] fn turn_off_and_on_move_codex_parts() {}
#[test] fn skills_only_record_is_missing_and_finish_install_adds_parts() {}
// restore_tests.rs
#[test] fn restore_removes_codex_parts_and_sets_aside_edits() {}
#[test] fn restore_of_disabled_plugin_removes_parked_parts() {}
// market_tests.rs (CLI)
#[test] fn plan_json_shows_codex_parts_with_losses() { /* plan.clients[1].delivery "parts", parts[] command translated losses[0].code "slash_name" path "~/.agents/skills/…" */ }
```
- [ ] **Step 2: Run to verify they fail** — `cargo test -p scenery-daemon --lib market_plugin restore_ && cargo test -p scenery-cli market` → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run to verify they pass** — `cargo test -p scenery-daemon --lib managed_paths::local market:: && cargo test -p scenery-cli market local && cargo test -p scenery-cli --test local_footprint --test market_footprint` → PASS.
- [ ] **Step 5: Commit**
```bash
git add crates/
git commit -m "market: install, update, remove, turn off and restore plugin commands and agents in Codex"
```

---

### Task 4: Cursor spec: commands and agents

**Files:** Create `market/adapters/cursor.rs`, `cursor_tests.rs`; modify `mod.rs` (`planners()`: `Cursor` → `PartsPlanner(&CURSOR)`), `market_plugin_tests.rs` (one install test).

**Interfaces:**
```rust
// cursor.rs — doc comment cites, "checked 2026-12-07" (cursor.com/docs redirects there):
//   https://docs.grok.com/build/agents-window/subagents
//   https://docs.grok.com/build/agents-window/customize-cursor
pub static CURSOR: CursorParts;
pub fn cursor_command_md(src: &Source, home: &Path) -> Translation;
pub fn cursor_agent_md(src: &Source, home: &Path) -> Translation;
pub const CURSOR_READ_ONLY_TOOLS: &[&str] = &["Read", "Grep", "Glob", "LS", "WebFetch", "WebSearch", "NotebookRead", "TodoWrite"];
```
- Command `edit` → `~/.cursor/commands/edit.md` = the body after `rewrite_vars`, frontmatter removed (format beyond "markdown" is undocumented). Losses: always `slash_name` (detail `"/edit"`, no plugin prefix); `description`, `allowed-tools` → `tool_limits`, `model`, `argument-hint` and other keys → their codes / `other_settings` (`description` → `other_settings` too: undocumented); `$ARGUMENTS`/`$N` → `arguments` (detail `"not documented for Cursor; left as text"`); `shell_lines`; `file_refs`. Command name must be a single safe path component else `invalid_name`.
- Agent `reviewer` → `~/.cursor/agents/reviewer.md`:
  ```
  ---
  name: reviewer
  description: Reviews a diff for bugs.
  readonly: true
  ---
  <body after rewrite_vars>
  ```
  `readonly: true` only per Decision 3; `model` never written (default `inherit`). Losses: `tools` set → `tool_list` (detail `"read-only"` when mapped, else `"can use every tool"`); `model`; other keys (handled `name`, `description`, `tools`, `model`) → `other_settings`.
- `name_taken`: command file exists; agent file exists, any `~/.cursor/agents/*.md` frontmatter `name` equal, or `~/.claude/agents/<name>.md` exists (Decision 4). `target_dirs`: `~/.cursor`, `~/.cursor/commands`, `~/.cursor/agents`.

- [ ] **Step 1: Re-check the docs** (both URLs). If `~/.cursor/commands/` or `~/.cursor/agents/` and its frontmatter fields are no longer stated, stop and report; that kind ships `skipped/not_yet`.
- [ ] **Step 2: Write the failing tests**: `cursor_contract_command_bytes`, `cursor_contract_agent_bytes` (YAML front parses back to the same `name`/`description`), `read_only_tool_list_becomes_readonly`, `bash_in_tools_is_not_readonly`, `claude_agents_file_is_a_clash`, `frontmatter_name_clash_in_other_file`, `command_losses_are_fixed`; in `market_plugin_tests.rs`: `install_gives_cursor_commands_and_agents`.
- [ ] **Step 3: Run to verify they fail** — `cargo test -p scenery-daemon --lib market::adapters::cursor` → FAIL.
- [ ] **Step 4: Implement**; run `cargo test -p scenery-daemon --lib market:: managed_paths::local::market_plugin` → PASS.
- [ ] **Step 5: Commit** — `git add crates/scenery-daemon && git commit -m "market: Cursor parts: plugin commands in ~/.cursor/commands, subagents in ~/.cursor/agents (docs checked 2026-12-07)"`

---

### Task 5: Gemini CLI spec: commands as TOML, agents with mapped tools

**Files:** Create `market/adapters/gemini.rs`, `gemini_tests.rs`; modify `mod.rs` (`planners()`: `GeminiCli` → `PartsPlanner(&GEMINI)`), `market_plugin_tests.rs`.

**Interfaces:**
```rust
// gemini.rs — doc comment cites, "checked 2026-12-07":
//   https://raw.githubusercontent.com/google-gemini/gemini-cli/main/docs/cli/custom-commands.md
//   https://raw.githubusercontent.com/google-gemini/gemini-cli/main/docs/core/subagents.md
//   https://raw.githubusercontent.com/google-gemini/gemini-cli/main/docs/reference/tools.md
pub static GEMINI: GeminiParts;
pub const GEMINI_TOOL_MAP: &[(&str, &str)] = &[
    ("Read", "read_file"), ("Write", "write_file"), ("Edit", "replace"), ("MultiEdit", "replace"),
    ("Glob", "glob"), ("Grep", "grep_search"), ("LS", "list_directory"), ("Bash", "run_shell_command"),
    ("WebFetch", "web_fetch"), ("WebSearch", "google_web_search"), ("TodoWrite", "write_todos"),
    ("AskUserQuestion", "ask_user"),
];
pub fn gemini_command_toml(src: &Source, home: &Path) -> Translation;
pub fn gemini_agent_md(src: &Source, home: &Path) -> Translation;
```
- Command `edit` of `writing` → `~/.gemini/commands/writing/edit.toml` (→ `/writing:edit`), via `toml_edit`:
  ```toml
  description = "Edit the text."
  prompt = """
  Edit the text: {{args}}"""
  ```
  `description` only when the source has one. Body: `rewrite_vars`, then `$ARGUMENTS` → `{{args}}`, `` !`cmd` `` → `!{cmd}` (Decision 9). Losses: `allowed-tools` → `tool_limits`; `model`; `$1`..`$9` → `arguments` (detail `"positional"`); `file_refs`; other keys (handled `description`, `allowed-tools`, `model`, `argument-hint`) → `other_settings`. No `slash_name` loss.
- Agent `reviewer` → `~/.gemini/agents/reviewer.md`:
  ```
  ---
  name: reviewer
  description: Reviews a diff for bugs.
  tools:
  - read_file
  - grep_search
  ---
  <body after rewrite_vars>
  ```
  `name` must match `^[a-z0-9_-]+$` (docs) else `invalid_name`. `tools`: absent → omitted (inherits all, as in Claude Code); set → each base name (text before `(`) mapped, duplicates removed, order kept; unmapped → loss `tools_dropped` (detail names, `mcp__*` included); a `Tool(pattern)` → loss `tool_patterns`; all unmapped → `skipped/no_mapped_tools` (Decision 3); `model` → loss `model` (not written); other keys (handled `name`, `description`, `tools`, `model`) → `other_settings`.
- `name_taken`: command file exists; agent file exists or any `~/.gemini/agents/*.md` frontmatter `name` equal. `target_dirs`: `~/.gemini`, `~/.gemini/commands`, `~/.gemini/commands/<plugin>`, `~/.gemini/agents`.

- [ ] **Step 1: Re-check the docs** (three URLs), including every right-hand name in `GEMINI_TOOL_MAP`; a name no longer listed is removed from the map (its tool becomes `tools_dropped`). If a folder or field is no longer stated, stop and report.
- [ ] **Step 2: Write the failing tests**: `gemini_contract_command_toml` (exact bytes; `toml_edit` parse → `prompt`, `description`), `arguments_and_shell_lines_are_translated`, `positional_args_are_a_loss`, `gemini_contract_agent_md`, `tools_are_mapped_and_unmapped_dropped_with_names`, `agent_with_no_mappable_tool_is_skipped`, `uppercase_agent_name_is_invalid`, `prompt_with_triple_quotes_round_trips`; `market_plugin_tests.rs`: `install_gives_gemini_namespaced_command_and_agent`.
- [ ] **Step 3: Run to verify they fail** — `cargo test -p scenery-daemon --lib market::adapters::gemini` → FAIL.
- [ ] **Step 4: Implement**; run `cargo test -p scenery-daemon --lib market:: managed_paths::local::market_plugin` → PASS.
- [ ] **Step 5: Commit** — `git add crates/scenery-daemon && git commit -m "market: Gemini CLI parts: plugin commands as namespaced TOML, subagents with mapped tools (docs checked 2026-12-07)"`

---

### Task 6: Inventory, app fixtures, CLAUDE.md

**Files:**
- Modify: `crates/scenery-daemon/src/managed_paths/inventory.rs`, `inventory_tests.rs`, `local/market_plugin.rs` (`live_trees`)
- Modify: `crates/scenery-cli/tests/app_contract.rs`; create `apps/macos/Fixtures/runner/market-plan-parts.json`, `market-install-plugin-parts.json`, `inventory-market-plugin-parts.json`; regenerate the other `market-*`/`inventory-market*` fixtures
- Modify: runner `CLAUDE.md` (new section "Cross-client plugins, part 2 (commands and agents)")

**Interfaces:**
- `live_trees` adds every parts client's recorded files (and the store) to `content_hash` and `check`.
- Inventory drops any `skill:shared:*` item whose path is a recorded `files` path of a `market_plugin` row (the Codex command-skills), like part skills. A plugin item's `clients[]` entry gains `delivered: [PartPlan]` (skip if empty), `path` = the client folder (`~/.codex`, …), `result` = the record's status.
- Fixtures: `plugins_tarball`'s `writing` plugin gains `agents/reviewer.md` (`---\nname: reviewer\ndescription: Reviews text.\ntools: Read, Grep, Task\n---\nReview it.\n`) and `commands/edit.md` gains frontmatter `description: Edit the text.` and a `$ARGUMENTS` line. A new home with `~/.claude`, `~/.codex`, `~/.cursor`, `~/.gemini` and a user file `~/.cursor/agents/reviewer.md` (clash):

| file | argv | exit |
|---|---|---|
| `market-plan-parts.json` | `market plan market:…:plugin:writing --json` | 0 |
| `market-install-plugin-parts.json` | `market install market:…:plugin:writing --json` | 0 |
| `inventory-market-plugin-parts.json` | `inventory --json` | 0 |
| (not saved) | `local restore --json` → the three client folders hold only the user's file afterwards | 0 |

- [ ] **Step 1: Write the failing tests**: `inventory_tests.rs` `codex_command_skills_are_folded_into_the_plugin`, `parts_files_count_in_plugin_hash_and_check`, `parts_client_lists_delivered_parts`; `app_contract.rs` asserts: plan codex `delivery == "parts"` with a `command` part `losses[0].code == "slash_name"`; cursor agent part `reviewer` `skipped`/`name_taken`; gemini agent part losses include `tools_dropped` with detail `"Task"`; install result cursor `partial`; inventory has no `skill:shared:writing-edit`; after restore `~/.cursor/agents/reviewer.md` bytes unchanged and no other file under the three client folders.
- [ ] **Step 2: Run to verify they fail** — `cargo test -p scenery-daemon --lib inventory && cargo test -p scenery-cli --test app_contract` → FAIL.
- [ ] **Step 3: Implement**; regenerate with `SCENERY_UPDATE_APP_FIXTURES=1 cargo test -p scenery-cli --test app_contract`, review the diff (existing fixtures change only where the `writing` plugin's new files and hash appear); write the `CLAUDE.md` section (paths per client, translations and loss codes, clash rules, store, Turn off parking, the docs URLs and date, Decisions 1–10 in one line each).
- [ ] **Step 4: Run to verify they pass** — `cargo test -p scenery-daemon --lib && cargo test -p scenery-cli && cargo test -p scenery-core --lib && cargo clippy --all-targets -- -D warnings && cargo fmt --check` → PASS.
- [ ] **Step 5: Commit** — `git add crates apps/macos/Fixtures/runner CLAUDE.md && git commit -m "market: inventory folds plugin parts into the plugin, app fixtures for commands and agents"`

---

### Task 7: App: parts, losses and clashes on the card, the result and the installed page

**Files:**
- Modify: `apps/macos/Sources/SceneryKit/Models/PluginPlan.swift`, `Market/PluginCardPresentation.swift`, `Copy.swift`; `apps/macos/Sources/SceneryApp/Views/Market/ClientLinesView.swift`, `Snapshot/SnapshotRenderer.swift`
- Test: `apps/macos/Tests/SceneryKitTests/PluginPlanTests.swift`, `CopyTests`

**Interfaces:**
```swift
public struct Loss: Codable, Equatable { public let code: String; public let detail: String? }
// PartPlan gains: losses: [Loss] (decodes missing as []), path: String?
// ClientResult and InventoryClient gain: delivered: [PartPlan] (missing as [])
// ClientLine gains: public let delivered: [String]   // one line per translated part, its losses after it; shown in normal secondary text, not muted
public enum PluginCardPresenter { static func deliveredLines(_ parts: [PartPlan]) -> [String] }   // used by planLines, resultLines, installedLines
```
- `deliveredLines`: for each part with `delivery == "translated"`: `Copy.format(.partDelivered, kindSingular, name, path)` ("Command edit: ~/.cursor/commands/edit.md"), then each loss as `"  " + lossText(loss)`. Skipped parts keep using `skipLines`, which gains `name_taken` (`partNameTaken` naming the part), `invalid_name`, `no_mapped_tools`, `unreadable`; `blocked` `folder_unusable` shows the runner's message as the status (existing path).
- Copy keys (exact text): `partDelivered` "%@ %@: %@", `partKindCommand` "Command", `partKindAgent` "Agent", `partNameTaken` "%@: you already have one with this name; Scenery leaves it as it is", `partInvalidName` "%@: its name does not fit this client", `partNoMappedTools` "%@: none of its tools exist in this client, so it is not added", `partUnreadable` "%@: could not be read", `lossSlashName` "Run it as %@", `lossToolLimits` "Its tool limits are not kept", `lossModel` "Its model choice is not kept", `lossArguments` "Text typed after its name is not passed in", `lossArgumentsPositional` "Numbered arguments ($1, $2…) are not passed in", `lossShellLines` "Shell lines are left as text", `lossFileRefs` "@file references are left as text", `lossClaudeVariables` "Claude Code variables are left as text: %@", `lossPluginRootSpace` "A shell line uses the plugin folder, whose path has a space", `lossToolList` "Its tool list is not kept: %@", `lossToolsDropped` "Tools this client does not have were dropped: %@", `lossToolPatterns` "Tool limits like Bash(git:*) are not kept", `lossOtherSettings` "Settings this client has no place for: %@", `lossUnknown` "Something is not carried over: %@" (unknown code; detail or code). `tool_list` details map: "read-only" → "it runs read-only", "shell turned off" → "it runs without the shell", "can use every tool" → "it can use every tool".
- Views: `ClientLinesView` shows `delivered` under the status in `Theme` secondary text (no icon colour, never green); snapshot scenarios `market-detail-plugin-card-parts`, `market-detail-plugin-results-parts`, `detail-installed-market-plugin-parts` from the three Task 6 fixtures.

- [ ] **Step 1: Write the failing tests**: `parts_plan_fixture_decodes` (`market-plan-parts.json`: codex `.someParts`, a part with `losses.first?.code == "slash_name"`), `delivered_lines_name_path_and_losses`, `name_taken_is_a_skip_line_naming_the_part`, `unknown_loss_code_is_shown_not_hidden`, `installed_page_lists_delivered_parts` (`inventory-market-plugin-parts.json`), `old_fixtures_still_decode_without_losses`; add every new key to `CopyTests`; register the three snapshot scenarios.
- [ ] **Step 2: Run to verify they fail** — `cd apps/macos && scripts/test.sh --filter "PluginPlan|Copy"` → FAIL to build.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Verify** — `cd apps/macos && scripts/test.sh && scripts/snapshots.sh "$TMPDIR/scn-snaps"`; review the new PNGs at minimum width (paths readable, loss lines wrap, nothing green).
- [ ] **Step 5: Commit** — `git add apps/macos && git commit -m "app: show plugin commands and agents per client with what each translation loses and names left alone"`

---

### Controller step (not an implementer task)

After Task 7, in a throwaway `HOME` on the dev Mac (never the real home, no client run): `market add` a real public plugin repo with commands and agents (for example `obra/superpowers`), `market plan --json`, `market install --json`, list the written files under `~/.agents/skills`, `~/.codex/agents`, `~/.cursor/{commands,agents}`, `~/.gemini/{commands,agents}` and read two of each by eye against the docs examples above; `local disable`/`enable`; `local restore --json`; `find "$HOME" -newer <marker>` shows nothing left. Record on the board card. Seeing the parts load in the real clients is design build step 5.
