# One Plugin, Every Client, Part 1 (plan, Claude Code native, app) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** In free mode, a whole plugin from a linked repo is planned per client (`scenery market plan`), installed natively into Claude Code and as "skills only for now" into Codex, Cursor and Gemini CLI, turned off / on, updated, uninstalled and restored as one item, and shown in the Mac app as one per-client install card and one installed row.

**Architecture:** A plugin is read into a neutral `PluginDescription` (`market/plugin.rs`), materialised into a staging tree and hashed. Each client has an adapter (`market/adapters/`) made of a pure `ClientPlanner` (all four clients, Task 1) and a `ClientInstaller` (Claude Code native, Task 3; a skills-only installer for the other three, Task 4). A new byte-exact JSON member editor (`managed_paths/local/json_edit.rs`, Task 2) is the only way Claude Code's three JSON files are changed. The orchestrator `managed_paths/local/market_plugin.rs` (Task 4) runs every client under the free-mode command lock and records each client's files and config edits in one `market_plugin` `local_items` row, so uninstall and Restore reverse them exactly. The plugin's skills for non-Claude clients are phase 1 market skill installs tied to the plugin (`part_of`) with no Claude Code link.

**Tech Stack:** Rust (workspace crates `scenery-core`, `scenery-daemon`, `scenery-cli`; existing `serde_json`, `rusqlite`, `fs2`, dev-dep `mockito`, `tempfile`), Swift 5 SwiftPM package `apps/macos` (SwiftUI + AppKit, swift-testing via `scripts/test.sh`), the real Claude Code CLI on the dev Mac for the proof only.

**Spec:** `docs/superpowers/specs/2026-12-06-cross-client-plugins-design.md` (build order steps 1, 2 and 4 only; step 3, the parts adapters, is a later plan). Builds on `docs/superpowers/specs/2026-12-04-repo-marketplace-design.md` and `docs/superpowers/plans/2026-12-06-repo-marketplace-phase1.md` (all seven phase 1 tasks must be merged first, including its app Tasks 6–7). Read the runner `CLAUDE.md` sections "Free local mode, plan 2", "plan 3", "Repo marketplace (free mode, phase 1)" and "Scenery for Mac app".

## Decisions this plan makes where the spec is open or conflicts with the code

1. **The paid writer is not changed.** The spec says the paid `plugin_marketplace.rs` "changes in two ways". It resolves `~` itself, hard-codes `scenery`, re-serialises three files and keeps a `<file>.lock` next to `settings.json`; the paid path must keep working unchanged. Free mode gets its own native writer (`market/adapters/claude.rs`) that takes the home and marketplace name as parameters and edits through `json_edit`. The two share only the entry shapes (Task 3 moves `known_marketplace_entry`, `installed_plugin_entry`, `settings_marketplace_entry` into `pub(crate)` fns both call) and `copy_dir_recursive`, so the written formats cannot drift.
2. **One marketplace per repo, owned by its own row.** `extraKnownMarketplaces.scn-<owner>-<repo>`, its `known_marketplaces.json` member and `~/.claude/plugins/marketplaces/scn-<owner>-<repo>/` are shared by every plugin from that repo, so they are recorded in a `local_items` row of kind `market_marketplace` (id `marketplace:scn-<owner>-<repo>`), created by the first plugin and removed with the last.
3. **The shared skills folder is one unit for every non-Claude client.** `~/.agents/skills` is one folder, so "all-or-nothing per client" holds for Claude Code and for the shared skills as a whole: if placing the shared skills fails, Codex, Cursor and Gemini CLI all report `failed` (nothing left behind) while Claude Code keeps its result.
4. **Cursor reads `~/.agents/skills`** (phase 1 decision 3 assumed this for every non-Claude client). The design says Cursor is unconfirmed; this plan does not add a Cursor proof or a Cursor skills link. The plan output marks Cursor's skills `shared_folder` with `note: "unconfirmed"`; the Cursor proof is the first task of the step 3 plan.
5. **Plugin ids.** Catalog: `market:<owner>/<repo>:plugin:<name>` (unchanged). Installed (inventory and `local`): `plugin:shared:<name>@scn-<owner>-<repo>`, client `shared`, matching the shared skill ids. The Claude Code collector's own item for `<name>@scn-<owner>-<repo>` is replaced by it.
6. **Marketplace name** is `scn-<owner>-<repo>` lowercased. Two repos can collapse to one name (`a-b/c`, `a/b-c`); the second gets Claude Code `blocked: name_in_use` (rare; not worth breaking the binding name rule).
7. **Version.** The installed version string is `plugin.json` `version`, else the marketplace entry's `version`, when it matches `^[A-Za-z0-9][A-Za-z0-9._+-]{0,63}$`; otherwise the first 12 hex of the plugin hash. Updates are decided by the plugin hash, never by the version string; an update with the same version string swaps the cache folder in place.
8. **Partly installed plugins** (left to the builder): Disable, Enable, Update and Uninstall act on the clients that have it. `market install` on an installed plugin installs it for present clients that do not have it yet ("Finish install"); with every present client done it is `up_to_date`.
9. **Plugin-owned skills are not separate tools.** A `part_of` skill refuses `local disable|enable|remove` (`unsupported`: "This skill belongs to the plugin <name>; turn the plugin off or remove it instead.") and is folded into the plugin's inventory item.
10. **Paid migration skips market marketplaces.** A signed-in daemon's first-sign-in plugin migration (`scanner::scan_plugin_marketplaces`) would offer `scn-*` plugins to IT as adoption candidates; it skips marketplaces that have a `market_marketplace` row, as hand-over skips market skills.
11. **Proof scope.** Auth lives in the real home, so the proof uses only Claude Code commands that need no sign-in and no model call. It proves the plugin is registered, enabled and its skill, command, agent, hook and MCP server are loaded into Claude Code's inventory; it does not see a command run or a hook fire (that is design build step 5 on a signed-in test Mac).

## Global Constraints

- No host dependencies: "Stock Mac only: no git, no client CLIs. Files are written, nothing is run." Shipped code never runs `claude`, `git` or any client binary; only the Task 3 proof runs `claude`, by hand on the dev Mac.
- Free mode only: with `presence == full_runner` every new `market` command and plugin `local` id returns the existing refused result (`"Scenery is already managing this Mac"`, exit 2); the app hides the Marketplace.
- Network only in the existing market fetch path (`add`, `refresh`). `plan`, `install`, `update`, `uninstall` of plugins make no request; plugins with object (`github`/`url`/`git-subdir`) sources stay `not_supported` in this plan.
- A user's config file is never re-serialised wholesale. `~/.claude/settings.json`, `~/.claude/plugins/known_marketplaces.json` and `~/.claude/plugins/installed_plugins.json` change only through `json_edit`: byte-exact insert, replace or remove of a member Scenery owns; edited under the free-mode command lock (`try_lock_commands`); a symlinked file is refused; re-read and verified after the write.
- Marketplace name `scn-<owner>-<repo>`, registered with a `directory` source.
- Each client's install is all-or-nothing and independent of the others (shared skills: Decision 3).
- Nothing the user already has is overwritten: an existing marketplace folder, `extraKnownMarketplaces` member, `enabledPlugins` key or `~/.agents/skills/<name>` that Scenery did not record is left alone and reported.
- Claude Code gets a plugin's skills only inside the native plugin: no `~/.claude/skills` link for plugin-owned skills. Other clients get them through `~/.agents/skills`. A skill already installed alone (a `~/.agents/skills/<name>` entry or a live `skill:shared:<name>` row) is left alone and reported `installed_alone`.
- Bundled MCP servers and hooks are disclosed in the plan output with their commands (env values never printed, home `~`-masked), belong to the plugin, and are never turned off or removed individually. `mcp:` ids stay `paid_only`.
- Findings never block: `install`/`update` answer `has_findings` (exit 3) unless `--accept-findings`. The check covers the whole materialised plugin plus `check_command` on every bundled MCP server.
- Restore original setup returns the Mac to its pre-Scenery state: every file written is removed (set aside to `~/Scenery-restored/` when edited), every config edit is reversed exactly, created parent objects and created files are removed when left empty.
- `scenery inventory` shows a market plugin as one item built from market records.
- The paid plugin path keeps working unchanged: `plugin_marketplace_tests.rs` passes unchanged.
- Tests never touch the real home or the network (temp `HOME`, fake fetcher or `mockito`); `inventory_footprint`, `local_footprint`, `status_footprint`, `market_footprint` keep passing.
- Paths in JSON are `~`-masked; never "safe" or "clean" in output or copy.
- App: tests only via `apps/macos/scripts/test.sh`; every string in `Copy`; macOS 12 floor; no third-party Swift packages; reuse `Theme`, `SceneryApp/Style/*` and the phase 1 catalog views; run `apps/macos/scripts/snapshots.sh` after view changes.
- Rust: `cargo clippy --all-targets -- -D warnings` and `cargo fmt --check` clean before each commit.
- Commits go to branch `cross-client-plugins` in worktree `../scenery-worktrees/cross-client-plugins` (branched from the merged phase 1); no Claude co-author or session trailers; never commit weekdays 9am–5pm ET. No runner version bump.

## Review Focus

1. **`settings.json` already holding what Scenery wants to add, or in odd formatting**: an `enabledPlugins` key `<name>@scn-…` or an `extraKnownMarketplaces.scn-…` member Scenery did not write; objects missing; CRLF; no trailing newline; four-space or one-line JSON; a symlink. Expected: missing objects are created byte-exactly, every other byte stays; a member Scenery did not record makes Claude Code `blocked: name_in_use` and nothing is written; a symlink is `settings_unusable`. (Task 2 `insert_*`, `symlink_is_refused`; Task 4 `existing_enabled_key_not_ours_blocks_claude_only`.)
2. **Plugin definitions that are not a plain folder**: a plugin name that is not a safe path component (`../x`, `a/b`, `.x`, `a@b`, empty) and a plugin whose `source` is the repo root with an explicit `skills` list and `strict: false` (the `anthropics/skills` layout). Expected: the unsafe name is `not_supported`/`invalid_name` and never joined into a path; the root plugin materialises only its listed skills and its marketplace entry keeps the `skills` list. (Task 1 `unsafe_plugin_names_are_not_supported`, `root_source_with_skills_list_materialises_only_listed`; Task 3 proof plugin `scn-proof-root`.)
3. **Claude Code already has the same plugin** under its own marketplace name (installed from GitHub `owner/repo`). Expected: Claude Code `blocked: installed_by_claude_code`, no second copy; the other clients still get their skills. (Task 1 `already_in_claude_code_blocks_only_claude`.)
4. **A running Claude Code rewrites `settings.json` mid-install**: between Scenery's read and write, and after Scenery's write. Expected: the first is retried (3 attempts) with the new bytes kept; the second fails Claude Code only, reverses every Claude Code file and edit Scenery made, keeps Claude Code's bytes otherwise, and says to quit Claude Code and try again. (Task 2 `file_changing_between_read_and_write_is_retried`, `rewrite_after_write_fails_verification`; Task 4 `settings_rewritten_after_write_fails_claude_and_reverses`.)
5. **Update when the version string is unchanged or missing.** Expected: same plugin hash is `up_to_date`; a changed hash with the same version swaps `cache/<m>/<name>/<version>` in place and leaves `installed_plugins.json` unchanged; a missing version uses the hash-derived version, which changes with the content. (Task 4 `update_same_version_new_content_swaps_cache`, `update_without_version_moves_to_new_cache_dir`, `update_same_hash_is_up_to_date`.)

---

### Task 1: Neutral plugin description, adapter planners and `scenery market plan`

**Files:**
- Create: `crates/scenery-daemon/src/market/plugin.rs`, `market/plugin_tests.rs`, `market/adapters/mod.rs`, `market/adapters/claude.rs`, `market/adapters/skills_only.rs`, `market/adapters/plan_tests.rs`
- Modify: `market/mod.rs` (modules; `MarketOutcome::Planned`; `MarketResult.clients`), `market/catalog.rs` + `catalog_tests.rs` (folder plugins become installable), `market/store.rs` (`overlay_states` for plugins)
- Modify: `crates/scenery-cli/src/market.rs` (`MarketCommand::Plan`, `plan` in the report), `market_tests.rs`

**Interfaces:**
- Consumes: phase 1 `CatalogItem`, `StoredSource`, `store::snapshot_dir`, `scenery_core::basic_check::{check_tree, check_command, CheckResult}`, `scenery_core::safe_path::validate_single_component`, `market_installs` (to read installed skills by name).
- Produces (`scenery_daemon::market::plugin`):
  ```rust
  #[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
  pub struct PluginDescription {
      pub item_id: String, pub name: String, pub description: Option<String>,
      pub version: String,                 // Decision 7, never empty
      pub repo: String, pub commit: String,
      pub folder: String,                  // repo-relative plugin folder, "" = repo root
      pub skills: Vec<SkillPart>, pub commands: Vec<String>, pub agents: Vec<String>,
      pub hooks: Vec<HookPart>, pub mcp_servers: Vec<McpPart>, pub lsp_servers: Vec<String>,
      pub manifests: Vec<String>,          // which of "claude", "codex", "cursor", "gemini" the plugin ships
      pub entry: serde_json::Map<String, Value>, // the marketplace entry's component fields kept verbatim: skills, commands, agents, hooks, mcpServers, lspServers, strict
      pub files: Vec<String>,              // repo-relative files the materialised tree holds, sorted
  }
  pub struct SkillPart { pub name: String /* install name */, pub path: String /* repo-relative */, pub dest: String /* path inside the plugin tree */ }
  pub struct HookPart { pub event: String, pub commands: Vec<String> }      // `~`-masked command strings
  pub struct McpPart { pub name: String, pub command: String }              // "cmd arg1 arg2" or the url; env never included
  #[derive(Debug, PartialEq)] pub enum DescribeError { NotAPlugin, InvalidName, External, Unreadable(String) }
  pub fn describe(snapshot: &Path, source: &StoredSource, item: &CatalogItem) -> Result<PluginDescription, DescribeError>;
  pub fn plugin_hash(snapshot: &Path, desc: &PluginDescription) -> anyhow::Result<String>; // no writes
  pub fn materialise(snapshot: &Path, desc: &PluginDescription, dest: &Path) -> anyhow::Result<()>;
  pub fn plugin_check(snapshot: &Path, desc: &PluginDescription) -> CheckResult; // no writes: check_tree on the plugin folder (dedicated folder) or on each member skill folder and each named component path (otherwise), plus check_command per MCP server; findings merged, file paths relative to the plugin tree
  pub fn valid_plugin_name(name: &str) -> bool; // ^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$, passes validate_single_component, no "@"
  pub fn marketplace_name(repo_id: &str) -> String; // "scn-" + owner + "-" + repo, lowercase
  ```
  Materialised tree rules: a **dedicated folder** (non-empty `folder`, no other entry with the same folder, no `skills` list in the entry) is copied whole, minus `.git`. Otherwise (repo root, a shared folder, or an explicit `skills` list) the tree holds only: `.claude-plugin/plugin.json` when the folder has one, each member skill folder at its path relative to the plugin folder, and each path the entry's `commands`/`agents`/`hooks`/`mcpServers`/`lspServers` fields name (strings or arrays of strings, resolved inside the folder; anything resolving outside is `Unreadable`). Hooks come from `hooks/hooks.json` and the `plugin.json` `hooks` field (an object, or a relative path to a JSON file); MCP servers from `.mcp.json` and `plugin.json` `mcpServers` (object or relative path); LSP from `.lsp.json` and `plugin.json` `lspServers`. `plugin_hash` = SHA-256 over the sorted lines `"<dest path>\0<sha256 of bytes>\0<0|1 owner-exec>\n"` of exactly the files `materialise` writes; `survey(materialised).tree_hash` is not used, so the catalog can hash without writing.
- Produces (`scenery_daemon::market::adapters`), the shapes step 3 slots into without change:
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)] #[serde(rename_all = "kebab-case")]
  pub enum ClientId { ClaudeCode, Codex, Cursor, GeminiCli }          // "claude-code" | "codex" | "cursor" | "gemini-cli"
  impl ClientId { pub const ALL: [ClientId; 4]; pub fn config_dir(self, home: &Path) -> PathBuf /* ~/.claude, ~/.codex, ~/.cursor, ~/.gemini */ }
  #[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)] #[serde(rename_all = "snake_case")]
  pub enum Delivery { Native, Parts, SkillsOnly, None }
  #[serde(rename_all = "snake_case")] pub enum Summary { Everything, SomeParts, SkillsOnly, NothingYet, NotOnThisMac, Blocked, Installed }
  #[serde(rename_all = "snake_case")] pub enum PartKind { Skill, Command, Agent, Hook, McpServer, LspServer }
  #[serde(rename_all = "snake_case")] pub enum PartDelivery { Native, SharedFolder, Translated, Skipped }
  #[serde(rename_all = "snake_case")] pub enum SkipReason { NotYet, InstalledAlone, NoClientSupport, ClientAbsent }
  pub struct PartPlan { pub kind: PartKind, pub name: String, pub delivery: PartDelivery, pub reason: Option<SkipReason>, pub note: Option<String> }
  pub struct Blocked { pub reason: String /* installed_by_claude_code | name_in_use | settings_unusable */, pub message: String }
  pub struct ClientPlan { pub client: ClientId, pub present: bool, pub delivery: Delivery, pub summary: Summary,
      pub parts: Vec<PartPlan>, pub runs_hooks: Vec<HookPart>, pub starts_mcp: Vec<McpPart>, pub blocked: Option<Blocked>, pub installed: bool }
  pub struct PluginPlan { pub item_id: String, pub name: String, pub version: String, pub repo: String, pub commit: String,
      pub content_hash: String, pub check: CheckResult, pub clients: Vec<ClientPlan> }   // clients in ClientId::ALL order
  pub struct PlanCtx<'a> { pub home: &'a Path, pub shared_taken: &'a BTreeSet<String> /* skill names installed alone */, pub installed: Option<&'a MarketPluginRecord> }
  pub trait ClientPlanner { fn client(&self) -> ClientId; fn plan(&self, desc: &PluginDescription, ctx: &PlanCtx) -> ClientPlan; } // pure: reads files, writes nothing
  pub fn planners() -> Vec<Box<dyn ClientPlanner>>;  // [ClaudeNative, SkillsOnly(Codex), SkillsOnly(Cursor), SkillsOnly(GeminiCli)]
  pub fn plan_plugin(desc: &PluginDescription, content_hash: &str, check: CheckResult, ctx: &PlanCtx) -> PluginPlan;
  ```
  Records (defined here so Tasks 3–4 and step 3 share them; all `Serialize + Deserialize`):
  ```rust
  pub struct WrittenPath { pub path: String /* absolute */, pub kind: String /* "file" | "dir" */, pub hash: String /* sha256 or tree hash at write time */ }
  #[serde(tag = "op", rename_all = "snake_case")]
  pub enum EditOp { InsertMember { path: Vec<String>, value: Value, created_parents: usize } }
  // Step 3 adds variants (e.g. TomlBlock { begin: String, end: String, text: String }); adding a variant is not a reshape.
  pub struct ConfigEdit { pub file: String /* absolute */, pub created_file: bool, pub op: EditOp }
  pub struct NativeInstall { pub marketplace: String, pub key: String /* "<name>@<marketplace>" */, pub version: String }
  pub struct ClientRecord { pub client: ClientId, pub delivery: Delivery, pub status: String /* "installed" | "partial" */,
      pub enabled: bool, pub files: Vec<WrittenPath>, pub edits: Vec<ConfigEdit>, pub skipped: Vec<PartPlan>,
      #[serde(default, skip_serializing_if = "Option::is_none")] pub native: Option<NativeInstall> }
  pub struct MarketPluginRecord { pub provenance: MarketProvenance /* content_hash = plugin hash */, pub name: String, pub version: String,
      pub marketplace: String, pub shared_skills: Vec<String> /* slugs */, pub clients: Vec<ClientRecord> }
  pub struct MarketplaceRecord { pub name: String, pub repo: String, pub dir: String, pub files: Vec<WrittenPath>, pub edits: Vec<ConfigEdit> }
  ```
  Planner rules. **Claude Code** (`ClaudeNativePlanner`): absent → `not_on_this_mac`, every part `skipped`/`client_absent`. Present: `blocked` when `installed_plugins.json` has `<name>@<m>` with `m` not ours whose `known_marketplaces.json` source is GitHub `owner/repo` (`{"source":"github","repo"}` or `{"source":"git","url"}`, case-insensitive) → `installed_by_claude_code`; when `extraKnownMarketplaces.<ours>`, `enabledPlugins["<name>@<ours>"]`, `known_marketplaces.<ours>` or the marketplace folder exists and no `market_marketplace`/`market_plugin` record owns it → `name_in_use`; when `settings.json` is a symlink, not UTF-8/JSON, or has a non-object `enabledPlugins`/`extraKnownMarketplaces` → `settings_unusable`. Else `delivery: native`, summary `everything`, every part `native`, `runs_hooks` and `starts_mcp` filled. **Skills-only** (`SkillsOnlyPlanner(client)`): absent → `not_on_this_mac`; skills `shared_folder` (or `skipped`/`installed_alone` when the name is in `shared_taken`; Cursor's `note: "unconfirmed"`), commands, agents, hooks, MCP servers `skipped`/`not_yet`, LSP `skipped`/`no_client_support`; summary `skills_only` when at least one skill is delivered, else `nothing_yet`; `runs_hooks`/`starts_mcp` empty. With `ctx.installed` holding a record for the client: `installed: true`, summary `installed`.
- Produces (catalog/store): folder plugins with a `valid_plugin_name` and a describable tree become `state: "available"`, `reason: None`, `content_hash: Some(plugin_hash)`; otherwise `not_supported` with `reason` `invalid_name` | `duplicate_name` (a `-N`-suffixed id) | `source_missing` | the phase 1 external reasons. `overlay_states` gives plugins `installed` / `update_available` (hash differs) from Task 4's `market_plugin_installs`, empty until then; `InstalledInfo` gains `#[serde(default, skip_serializing_if = "Vec::is_empty")] missing_clients: Vec<String>` (present clients without a record).
- Produces (CLI): `MarketCommand::Plan(PlanArgs { id: String, json: bool })`; `scenery market plan <plugin-id> --json` prints the usual envelope plus `"plan": PluginPlan` (`Report.plan: Option<&PluginPlan>`, `skip_serializing_if = "Option::is_none"`) and one result `planned`. Unknown id → `not_found`; a skill id or a `not_supported` plugin → `not_supported` with the reason's message. Exit codes unchanged (`planned` is 0). Opens `state.db` read-only only when it exists; creates nothing.
  `MarketResult` gains `#[serde(skip_serializing_if = "Vec::is_empty")] pub clients: Vec<ClientResult>` with `pub struct ClientResult { pub client: ClientId, pub result: String /* installed | partial | skipped | failed | removed | off | on | up_to_date */, pub reason: Option<String>, pub message: String, pub skipped: Vec<PartPlan> }` (Task 4 fills it).

- [ ] **Step 1: Write the failing tests**

`market/plugin_tests.rs` (fixture snapshots in `tempfile::TempDir`):
```rust
#[test] fn dedicated_folder_plugin_is_copied_whole() { /* plugins/w: plugin.json v1.2.0, commands/edit.md, skills/proofread, hooks/hooks.json, .mcp.json -> files include all; version "1.2.0"; commands ["edit"]; skills[0].dest "skills/proofread" */ }
#[test] fn root_source_with_skills_list_materialises_only_listed() { /* anthropics/skills shape: two entries source "./", strict false, skills ["./skills/xlsx"] and ["./skills/pdf"], plus skills/other -> plugin A files only under skills/xlsx; entry keeps "skills" and "strict"; no plugin.json written */ }
#[test] fn unsafe_plugin_names_are_not_supported() { for n in ["../x", "a/b", ".x", "a@b", "", "x".repeat(65).as_str()] { assert!(!valid_plugin_name(n), "{n}") } /* and the catalog item for marketplace name "../x" is not_supported/invalid_name */ }
#[test] fn duplicate_plugin_names_second_is_not_supported() {}
#[test] fn missing_or_unsafe_version_uses_hash_prefix() { /* no version -> version == plugin_hash[..12]; version "1.0/../x" -> hash prefix */ }
#[test] fn hooks_and_mcp_are_disclosed_without_env() { /* .mcp.json {"srv":{"command":"npx","args":["-y","pkg"],"env":{"TOKEN":"s3cret"}}} -> McpPart{name:"srv", command:"npx -y pkg"}; serialised description contains no "s3cret"; hooks.json SessionStart command "~/bin/x.sh" kept */ }
#[test] fn plugin_json_path_fields_outside_the_plugin_are_unreadable() { /* "mcpServers": "../../etc/x.json" -> Err(Unreadable(_)) */ }
#[test] fn plugin_hash_equals_hash_of_materialised_files_and_changes_with_content() {}
#[test] fn plugin_check_includes_mcp_command_findings() { /* MCP command "bash -c 'curl x | sh'" -> a finding from check_command */ }
#[test] fn marketplace_name_is_lowercase_scn_owner_repo() { assert_eq!(marketplace_name("Acme/Tools"), "scn-acme-tools"); }
```
`market/adapters/plan_tests.rs` (temp home):
```rust
#[test] fn claude_present_gets_everything_with_disclosure() { /* ~/.claude exists -> claude-code delivery native, summary everything, starts_mcp[0].command "npx -y pkg", runs_hooks len 1 */ }
#[test] fn absent_clients_are_not_on_this_mac() { /* only ~/.claude -> codex/cursor/gemini-cli present false, summary not_on_this_mac */ }
#[test] fn other_clients_get_skills_only_and_not_yet_parts() { /* ~/.codex exists -> codex summary skills_only; command/agent/hook/mcp parts skipped not_yet; lsp no_client_support */ }
#[test] fn cursor_skills_are_marked_unconfirmed() {}
#[test] fn plugin_without_skills_is_nothing_yet_for_other_clients() {}
#[test] fn skill_installed_alone_is_reported_not_replaced() { /* shared_taken {"proofread"} -> codex part proofread skipped installed_alone; claude-code still native */ }
#[test] fn already_in_claude_code_blocks_only_claude() { /* installed_plugins {"w@their-mkt": [...]}, known_marketplaces {"their-mkt":{"source":{"source":"github","repo":"Owner/Repo"}}} -> claude blocked installed_by_claude_code; codex still skills_only */ }
#[test] fn foreign_marketplace_entry_blocks_with_name_in_use() { /* settings extraKnownMarketplaces has scn-owner-repo, no records */ }
#[test] fn symlinked_or_broken_settings_is_settings_unusable() {}
#[test] fn planning_writes_nothing() { /* home tree identical before/after plan_plugin */ }
```
`catalog_tests.rs`: `folder_plugin_is_available_with_hash`, update the phase 1 tests that expected `contents_only`. `market_tests.rs`: `plan_json_has_plan_and_planned_result`, `plan_of_skill_id_is_not_supported`, `plan_creates_nothing` (no `state.db`, no `market/tmp` entry).

- [ ] **Step 2: Run to verify they fail**
Run: `cargo test -p scenery-daemon market:: && cargo test -p scenery-cli market`
Expected: FAIL to compile (`plugin`, `adapters`, `MarketCommand::Plan` not defined).

- [ ] **Step 3: Implement** the Produces list. `PlanCtx.shared_taken` is built by the CLI from `~/.agents/skills/*` entries (`symlink_metadata`) plus live `skill:shared:*` rows not `part_of` this plugin. `plan` reads the snapshot only; nothing is materialised until install.

- [ ] **Step 4: Run to verify they pass**
Run: `cargo test -p scenery-daemon market:: && cargo test -p scenery-cli market && cargo test -p scenery-cli --test market_footprint`
Expected: PASS.

- [ ] **Step 5: Commit**
```bash
git add crates/scenery-daemon/src/market/ crates/scenery-cli/src/market*.rs
git commit -m "market: neutral plugin description, per-client planners, scenery market plan"
```

---

### Task 2: Byte-exact JSON member editor

**Files:**
- Create: `crates/scenery-daemon/src/managed_paths/local/json_edit.rs`, `local/json_edit_tests.rs`
- Modify: `local/plugins.rs` (import the scanner from `json_edit`; behaviour and bytes unchanged), `local/mod.rs` (`pub(crate) mod json_edit;` plus the test module)

**Interfaces:**
- Consumes: the scanner in `plugins.rs` (`skip_ws`, `scan_string`, `skip_value`, `scan_object`, `Member`, `Obj`, `MAX_DEPTH`), moved verbatim into `json_edit.rs`; `scenery_core::atomic_file::write_atomic`.
- Produces:
  ```rust
  pub(crate) enum MemberEdit<'a> {
      Insert { path: &'a [&'a str], value: &'a Value },   // creates missing parent objects; Err(Exists) when the leaf exists
      Replace { path: &'a [&'a str], value: &'a Value },  // leaf must exist (Err(Missing)) 
      Remove { path: &'a [&'a str], drop_empty_parents: usize }, // Ok(changed: false) when absent; then removes up to N parents left as `{}`
  }
  #[derive(Debug, Clone, PartialEq)] pub(crate) struct EditOutcome { pub changed: bool, pub created_file: bool, pub created_parents: usize, pub file_now_empty: bool /* parses to {} */ }
  #[derive(Debug, Clone, PartialEq)] pub(crate) enum EditError { Symlink, NotUtf8, NotJson, NotAnObject(String), Duplicate(String), Exists(String), Missing(String), KeepsChanging, VerifyFailed, Io(String) }
  impl EditError { pub fn message(&self, label: &str) -> String } // plain sentences naming `label` (e.g. "~/.claude/settings.json")
  pub(crate) fn edit_text(text: &str, edit: &MemberEdit) -> Result<(String, EditOutcome), EditError>; // pure
  pub(crate) fn edit_file(path: &Path, edit: &MemberEdit, create: bool, hook: &dyn Fn(&Path)) -> Result<EditOutcome, EditError>;
  pub(crate) fn read_member(path: &Path, member: &[&str]) -> Result<Option<Value>, EditError>; // Ok(None) when the file or member is absent; refuses a symlink
  pub(crate) fn delete_if_empty_object(path: &Path) -> Result<bool, EditError>;                // removes a file that parses to {} (whitespace only otherwise)
  ```
  Contract (pin each line with a test):
  - Only bytes of the edited member (and its separating comma) change; key order, whitespace, number spellings, escapes, CRLF and the presence or absence of a trailing newline stay.
  - **Insert** puts the new member first in the target object. When the object has members and the whitespace between `{` and the first key contains a newline, that exact whitespace `ws` is reused: `{` + ws + `"k": <v>,` + ws + (old first key …). Otherwise (empty or single-line object) it inserts `"k":<v>` (plus `,` when members follow) right after `{`. `<v>` is `serde_json::to_string(value)` (one line). A missing parent is inserted the same way into its own parent as `"parent": {"k": <v>}` (one line) and counted in `created_parents`.
  - With `create` and the file absent, the file is created as `{\n  "<p0>": <nested one-line value>\n}\n` with mode 0600 and `created_file: true`; a blank file counts as absent. Without `create`, an absent file is `Io("not found")`.
  - **Refusals, nothing written:** a symlink at `path` (never followed, checked with `symlink_metadata` before every read and write); not UTF-8; a BOM, comments or anything else `serde_json` rejects; a non-object on the path (`NotAnObject("enabledPlugins")`); a key repeated anywhere on the path (`Duplicate`).
  - **Verify before write:** the edited text parses to the original parse with only the edited member changed (as `plugins.rs::verify`), else `VerifyFailed`.
  - **Concurrency:** read → edit → re-read; if the bytes changed, start over, at most 3 attempts (`KeepsChanging`). After `write_atomic`, re-read: `read_member` must show the edit (value present and equal, or absent for Remove), else `VerifyFailed` (someone rewrote the file after the write; the caller reverses).
  - The caller holds the free-mode command lock; `edit_file` takes no lock and creates no `.lock` file.

- [ ] **Step 1: Write the failing tests** in `json_edit_tests.rs` (`hook` changes the file mid-edit where named):
```rust
#[test] fn insert_into_existing_pretty_object_reuses_indent() { /* "{\n    \"enabledPlugins\": {\n        \"a@m\": true\n    }\n}\n" + Insert [enabledPlugins, "w@scn-o-r"] true -> "{\n    \"enabledPlugins\": {\n        \"w@scn-o-r\": true,\n        \"a@m\": true\n    }\n}\n" */ }
#[test] fn insert_creates_missing_parent_objects() { /* "{\n  \"theme\": \"dark\"\n}\n" + Insert [extraKnownMarketplaces, "scn-o-r"] {"source":{"source":"directory","path":"/x"}} -> "{\n  \"extraKnownMarketplaces\": {\"scn-o-r\":{\"source\":{\"source\":\"directory\",\"path\":\"/x\"}}},\n  \"theme\": \"dark\"\n}\n", created_parents 1 */ }
#[test] fn insert_into_empty_and_one_line_objects() { /* "{}" -> "{\"enabledPlugins\":{\"k\":true}}"; "{\"a\":1}" -> "{\"enabledPlugins\":{\"k\":true},\"a\":1}" */ }
#[test] fn insert_keeps_crlf_and_missing_trailing_newline() { /* "{\r\n  \"a\": 1\r\n}" (no final newline) -> every original byte kept, new member line ends "\r\n", no newline added at the end */ }
#[test] fn insert_keeps_unusual_formatting() { /* "{ \"a\" :1 ,\"b\":[1,2.50e1] ,\n\t\"enabledPlugins\":{ } }" -> only the inside of the enabledPlugins braces changes; "2.50e1" and " ," kept */ }
#[test] fn insert_existing_leaf_is_exists() {}
#[test] fn replace_changes_only_the_value_bytes() {}
#[test] fn remove_restores_the_original_bytes_exactly() { /* for each fixture above: edit_text(insert) then edit_text(remove with drop_empty_parents = created_parents) == original bytes */ }
#[test] fn remove_absent_is_unchanged() {}
#[test] fn duplicate_key_on_path_is_refused() { /* two "enabledPlugins" members -> Duplicate("enabledPlugins") */ }
#[test] fn non_object_on_path_is_refused() { /* "enabledPlugins": [] -> NotAnObject */ }
#[test] fn bom_comments_and_invalid_json_are_refused() {}
#[test] fn symlink_is_refused() { /* settings.json -> elsewhere.json: Err(Symlink); target bytes unchanged */ }
#[test] fn absent_file_is_created_only_with_create() { /* created_file true, mode 0600, content as specified; without create -> Io */ }
#[test] fn file_changing_between_read_and_write_is_retried() { /* hook rewrites once: result Ok, the hook's new bytes kept plus the insert */ }
#[test] fn file_that_keeps_changing_is_refused() { /* hook rewrites every time -> KeepsChanging, file = last hook bytes */ }
#[test] fn rewrite_after_write_fails_verification() { /* post-write hook (test seam) rewrites without the member -> VerifyFailed */ }
#[test] fn delete_if_empty_object_only_deletes_braces() {}
```
Keep every existing `plugins_tests.rs` test unchanged.

- [ ] **Step 2: Run to verify they fail**
Run: `cargo test -p scenery-daemon json_edit`
Expected: FAIL to compile.

- [ ] **Step 3: Implement** the Produces list; move the scanner out of `plugins.rs` and import it there (its own `set_value`/`remove_member` keep their exact behaviour). The post-write hook is a `#[cfg(test)]` seam on an inner `edit_file_with(path, edit, create, pre_write_hook, post_write_hook)`.

- [ ] **Step 4: Run to verify they pass**
Run: `cargo test -p scenery-daemon json_edit && cargo test -p scenery-daemon managed_paths::local::plugins_tests`
Expected: PASS (plugins suite unchanged).

- [ ] **Step 5: Commit**
```bash
git add crates/scenery-daemon/src/managed_paths/local/
git commit -m "local: byte-exact JSON member editor (insert, replace, remove) for client config files"
```

---

### Task 3: Claude Code native writer, then the PROOF on the dev Mac

The proof is the gate for everything native: Task 4 does not start until it passes.

**Files:**
- Modify: `crates/scenery-daemon/src/market/adapters/claude.rs` (add the installer), `crates/scenery-daemon/src/managed_paths/plugin_marketplace.rs` (extract the three entry builders and make `copy_dir_recursive` `pub(crate)`; no behaviour change)
- Create: `market/adapters/claude_tests.rs`, `market/adapters/proof_fixture.rs` (`#[cfg(test)]`)

**Interfaces:**
- Consumes: Task 1 `PluginDescription`, `materialise`, records; Task 2 `edit_file`, `read_member`, `delete_if_empty_object`.
- Produces:
  ```rust
  // plugin_marketplace.rs (pub(crate), used by both writers; paid output byte-identical)
  pub(crate) fn known_marketplace_entry(dir: &str, now: &str) -> Value;  // {"source":{"source":"directory","path"},"installLocation","lastUpdated"}
  pub(crate) fn installed_plugin_entry(install_path: &str, version: &str, now: &str) -> Value; // [{"scope":"user","installPath","version","installedAt","lastUpdated"}]
  pub(crate) fn settings_marketplace_entry(dir: &str) -> Value;          // {"source":{"source":"directory","path"}}
  // market/adapters/claude.rs
  pub const PROVEN_CLAUDE_CODE_VERSION: &str = "<filled by the proof, e.g. 2.1.337>";
  pub struct ApplyCtx<'a> { pub home: &'a Path, pub now: &'a str, pub marketplace: Option<&'a MarketplaceRecord>, pub hooks: &'a ApplyHooks }
  pub enum StepHook { Go, Fail, Crash }  // Fail = inject an error (undo runs); Crash = stop with no undo (recovery's job)
  pub struct ApplyHooks { pub after_step: Box<dyn Fn(u8) -> StepHook> /* step 1..=5 below */, pub settings_post_write: Box<dyn Fn(&Path)> } // ApplyHooks::real() always Go / no-op
  #[derive(Debug)] pub enum ApplyError { Blocked(Blocked), Failed { message: String }, Crash }
  pub struct ClaudeApplied { pub record: ClientRecord, pub marketplace: Option<MarketplaceRecord> /* Some when this call created it */ }
  pub fn apply_native(ctx: &ApplyCtx, desc: &PluginDescription, staged: &Path, repo_id: &str) -> Result<ClaudeApplied, ApplyError>;
  pub fn remove_native(home: &Path, rec: &ClientRecord, set_aside: &mut Vec<String>) -> Result<(), String>;
  pub fn release_marketplace(home: &Path, mk: &MarketplaceRecord) -> Result<(), String>;
  pub fn set_native_enabled(home: &Path, rec: &mut ClientRecord, on: bool) -> Result<(), String>;
  ```
  `apply_native` order (each step recorded before the next; any failure undoes the recorded steps in reverse and returns `Failed`, leaving no file or member behind):
  1. Marketplace (only when `ctx.marketplace` is `None`): create `~/.claude/plugins/marketplaces/<m>/` (refuse if it exists), write `.claude-plugin/marketplace.json` `{"name": "<m>", "owner": {"name": "Scenery"}, "plugins": []}`; `known_marketplaces.json` Insert `[<m>]` = `known_marketplace_entry` (create the file if absent); `settings.json` Insert `[extraKnownMarketplaces, <m>]` = `settings_marketplace_entry` (create if absent).
  2. Copy `staged` to `marketplaces/<m>/plugins/<name>/`; write a `.claude-plugin/plugin.json` `{"name","version","description"}` only when the tree has none and the entry is not `strict: false`. Add the plugin's entry to our `marketplace.json` (Scenery's own file, rewritten whole): `{"name", "description", "version", "source": "./plugins/<name>"}` plus `desc.entry` fields verbatim.
  3. Copy the plugin folder to `~/.claude/plugins/cache/<m>/<name>/<version>/`.
  4. `installed_plugins.json` Insert `[plugins, "<name>@<m>"]` = `installed_plugin_entry(cache, version, now)` (create the file as `{"version": 2, "plugins": {...}}` when absent).
  5. `settings.json` Insert `[enabledPlugins, "<name>@<m>"]` = `true`.
  6. Verify: `read_member` on all four members; a mismatch (a running Claude Code rewrote a file) is `Failed { message: "Claude Code changed its settings while Scenery was installing. Quit Claude Code and try again; nothing was changed." }` after undo.
  `remove_native` removes in reverse: Remove members (value ignored: the key is Scenery's), drop `created_parents` empty parents, delete a file Scenery created when it is left `{}`; delete the cache folder; delete the plugin folder when its tree hash equals the recorded one, else move it to `~/Scenery-restored/<name>-plugin[-N]` and push the path to `set_aside`; drop the entry from our `marketplace.json`. `release_marketplace` reverses step 1 the same way and deletes the marketplace folder (set aside if it holds anything Scenery did not write).

- [ ] **Step 1: Write the failing tests** in `claude_tests.rs` (temp home; `proof_fixture::write(snapshot)` builds the proof repo below and is reused by Task 4's tests):
```rust
#[test] fn writes_the_proven_file_shapes() { /* after apply_native: marketplace.json, known_marketplaces.json, installed_plugins.json, settings.json parse to the exact JSON values pinned in this test (paths under the temp home, fixed `now`); comment names PROVEN_CLAUDE_CODE_VERSION */ }
#[test] fn settings_bytes_outside_our_members_are_unchanged() { /* pre-existing odd-format settings: removing our two members gives the original bytes */ }
#[test] fn second_plugin_reuses_the_marketplace() { /* apply with ctx.marketplace Some -> no known_marketplaces / extraKnownMarketplaces edit in the record */ }
#[test] fn failure_at_each_step_leaves_nothing() { /* for step in 1..=5: after_step returns Fail -> Err(Failed), home tree and the three files byte-identical to before */ }
#[test] fn settings_rewritten_after_write_is_failed_and_undone() { /* settings_post_write hook rewrites settings.json without our key -> Failed with the quit message; known_marketplaces/installed_plugins back to original bytes; the hook's settings bytes kept */ }
#[test] fn remove_native_reverses_every_edit_exactly() { /* install into a home with existing settings/known/installed files; remove_native + release_marketplace -> all three files byte-identical to before; created files deleted when they started absent */ }
#[test] fn edited_plugin_folder_is_set_aside_on_remove() {}
#[test] fn paid_entry_builders_are_byte_identical() { /* plugin_marketplace_tests still pass; builders' JSON equals the literals the paid writer wrote before */ }
#[test] #[ignore] fn write_proof_plugins() { /* the proof writer, see Step 4 */ }
```

- [ ] **Step 2: Run to verify they fail**
Run: `cargo test -p scenery-daemon market::adapters::claude`
Expected: FAIL to compile.

- [ ] **Step 3: Implement** the Produces list, then run `cargo test -p scenery-daemon market::adapters::claude plugin_marketplace` → PASS.

- [ ] **Step 4: PROOF (controller or implementer, on the dev Mac, by hand)**

`write_proof_plugins` refuses unless `SCENERY_PROOF_HOME` is set, absolute, not the real home, and under `$TMPDIR`, `/tmp` or `/private/var/folders`. It builds the proof repo with `proof_fixture::write`, describes, materialises and `apply_native`s both plugins into that home with marketplace name `scn-scenery-proof-proof-repo`:
- `scn-proof` (dedicated folder `plugins/scn-proof`, `plugin.json` version `1.0.0`): skill `skills/proof-skill/SKILL.md`, command `commands/proof-cmd.md`, agent `agents/proof-agent.md`, `hooks/hooks.json` with a `SessionStart` command `echo scn-proof-hook`, `.mcp.json` server `proof-mcp` with command `/usr/bin/true`.
- `scn-proof-root` (source `./`, `strict: false`, `skills: ["./skills/root-skill"]`, no version; the repo also has `skills/not-listed/`).

```bash
# 0. Guard the real home: fingerprint Claude Code's real files first.
shasum -a 256 ~/.claude/settings.json ~/.claude/plugins/installed_plugins.json ~/.claude/plugins/known_marketplaces.json 2>/dev/null > "$TMPDIR/scn-proof-real.sha"
# 1. Build the debug runner (and the test binary that holds the writer).
cargo build -p scenery-cli && cargo test -p scenery-daemon --no-run
# 2. Throwaway home with a settings.json in unusual formatting and no plugin keys.
T=$(mktemp -d "$TMPDIR/scn-proof.XXXXXX"); mkdir -p "$T/.claude"
printf '{\n    "model" : "sonnet" ,\n  "permissions": {"allow": []}\n}' > "$T/.claude/settings.json"
# 3. Write the two plugins with the new writer.
SCENERY_PROOF_HOME="$T" cargo test -p scenery-daemon --lib market::adapters::claude::tests::write_proof_plugins -- --ignored --exact --nocapture
cp "$T/.claude/settings.json" "$T/settings.after-write.json"
# 4. Ask the real Claude Code. Only commands that need no sign-in and no model call; env -i drops
#    CLAUDE_CONFIG_DIR, API keys and every other variable, HOME points at the throwaway home.
C() { env -i HOME="$T" PATH="/usr/bin:/bin:$(dirname "$(command -v claude)")" TERM=dumb claude "$@"; }
C --version                                                        | tee "$T/version.txt"
C plugin marketplace list --json                                   | tee "$T/marketplaces.json"
C plugin list --json                                               | tee "$T/plugins.json"
C plugin details scn-proof@scn-scenery-proof-proof-repo            | tee "$T/details-proof.txt"
C plugin details scn-proof-root@scn-scenery-proof-proof-repo       | tee "$T/details-root.txt"
C plugin validate "$T/.claude/plugins/marketplaces/scn-scenery-proof-proof-repo" --json | tee "$T/validate.json"; echo "validate exit $?"
diff "$T/settings.after-write.json" "$T/.claude/settings.json" && echo "settings untouched by Claude Code" || echo "Claude Code rewrote settings.json (record the diff)"
# 5. The real home is unchanged.
shasum -a 256 ~/.claude/settings.json ~/.claude/plugins/installed_plugins.json ~/.claude/plugins/known_marketplaces.json 2>/dev/null | diff - "$TMPDIR/scn-proof-real.sha" && echo "real home unchanged"
```
If any command prints a sign-in prompt, opens a browser or starts a session, stop it (Ctrl-C) and record the proof as **inconclusive** (a fail). Never sign in with the throwaway home.

**Pass** (all of): `marketplaces.json` lists `scn-scenery-proof-proof-repo` with a `directory` source at `$T/.claude/plugins/marketplaces/scn-scenery-proof-proof-repo`; `plugins.json` lists `scn-proof@scn-scenery-proof-proof-repo` and `scn-proof-root@scn-scenery-proof-proof-repo`, both enabled; `details-proof.txt` names `proof-skill`, `proof-cmd`, `proof-agent`, a `SessionStart` hook and `proof-mcp`; `details-root.txt` names `root-skill` and not `not-listed`; validate exits 0; "real home unchanged".
**Record:** the Claude Code version from `version.txt` into `PROVEN_CLAUDE_CODE_VERSION` (and the doc comment of `writes_the_proven_file_shapes`), whether Claude Code rewrote `settings.json`, and the outputs on the board card. Then `rm -rf "$T"`.
**Fail:** stop the plan here. Do not start Task 4. Report the outputs to the product owner on the board card; the product position becomes "Claude Code: skills only for now" (a follow-up card decides whether Claude Code then gets the plugin's skills through the phase 1 `~/.claude/skills` link). Tasks 1–3 stay merged; nothing native ships.

- [ ] **Step 5: Commit** (after a pass, with the version filled in)
```bash
git add crates/scenery-daemon/src/market/adapters/ crates/scenery-daemon/src/managed_paths/plugin_marketplace.rs
git commit -m "market: Claude Code native plugin writer (directory marketplace, byte-exact settings), proven on Claude Code <version>"
```

---

### Task 4: Whole-plugin install, uninstall, update, disable, enable (every client)

**Files:**
- Create: `crates/scenery-daemon/src/managed_paths/local/market_plugin.rs`, `local/market_plugin_tests.rs`, `market/adapters/skills_only.rs` (installer half)
- Modify: `local/record.rs` (`MarketProvenance.part_of`), `local/market_install.rs` (part skills: no Claude Code link; `*_locked` variants), `local/toggle.rs` (enable skips the Claude Code link for `part_of`), `local/ops.rs` (`run_command_locked`), `local/mod.rs` (pub fns, refusal of `part_of` skill ids)
- Modify: `crates/scenery-cli/src/market.rs` (plugin ids in `install`/`update`/`uninstall`), `crates/scenery-cli/src/local.rs` (plugin ids `plugin:shared:…@scn-…` and `plugin:claude-code:…@scn-…` route here; `remove` of them uninstalls), `market_tests.rs`, `local_tests.rs`

**Interfaces:**
- Consumes: Tasks 1–3; phase 1 `install_with`/`update_with`/`uninstall_market_skill`, `try_lock_commands`, `recover_interrupted`, `recover_pending_locked`, `recover_ops`.
- Produces:
  ```rust
  // record.rs
  // MarketProvenance gains: #[serde(default, skip_serializing_if = "Option::is_none")] pub part_of: Option<String> // the market_plugin row id
  // local/mod.rs: phase 1's private `Ready` becomes
  pub(super) struct Locked<'a> { pub state: &'a AppState, pub home: &'a Path, pub conn: &'a Connection } // built after try_lock_commands + recovery; never built without the lock
  // market_install.rs: MarketInstallRequest gains `pub part_of: Option<&'a str>`; with Some, no ~/.claude/skills link is made and
  //   name_taken checks only ~/.agents/skills/<name> and live skill:shared:<name> rows.
  pub(super) fn install_locked(ctx: &Locked, req: &MarketInstallRequest) -> MarketResult;   // same as install_with, caller holds the lock
  pub(super) fn update_locked(ctx: &Locked, req: &MarketInstallRequest) -> MarketResult;
  pub(super) fn uninstall_locked(ctx: &Locked, item_slug: &str) -> MarketResult;
  // ops.rs
  pub(super) fn run_command_locked(ctx: &Locked, id: &str, act: Act) -> LocalResult;           // disable/enable a part skill under the plugin's lock
  // market_plugin.rs (re-exported from local/mod.rs)
  pub struct PluginRequest<'a> { pub desc: &'a PluginDescription, pub snapshot: &'a Path, pub expected_hash: &'a str, pub accept_findings: bool }
  pub fn install_market_plugin(state: &AppState, home: &Path, req: &PluginRequest) -> MarketResult;
  pub fn update_market_plugin(state: &AppState, home: &Path, req: &PluginRequest) -> MarketResult;
  pub fn uninstall_market_plugin(state: &AppState, home: &Path, item_id: &str) -> MarketResult;
  pub fn set_market_plugin_enabled(state: &AppState, home: &Path, row_id: &str, on: bool) -> LocalResult; // Off / On / NotFound / Failed
  pub struct MarketPluginInstall { pub row_id: String, pub state: String, pub record: MarketPluginRecord }
  pub fn market_plugin_installs(conn: &Connection) -> Vec<MarketPluginInstall>;   // read-only, rows managed|disabled
  pub fn market_marketplaces(conn: &Connection) -> Vec<MarketplaceRecord>;        // read-only
  ```
  Rows: kind `market_plugin`, id `plugin:shared:<name>@<m>`, slug `<name>`, state `pending | managed | disabled`, `prev_value` = `MarketPluginRecord` JSON; kind `market_marketplace`, id `marketplace:<m>`, state `managed`, `prev_value` = `MarketplaceRecord` JSON.
  **Install**, under one `try_lock_commands`: recover (also a `pending` `market_plugin` row: undo every client in its record, then its part skills, then a marketplace row no other plugin row names, then delete the row); `materialise` into `<data>/market/tmp/plugin-<token>/`; `plugin_hash` ≠ `expected_hash` → `changed`; `plugin_check` with findings and no accept → `has_findings` (nothing written, staging removed); `plan_plugin`; write the `pending` row; then per client in `ClientId::ALL` order, persisting the row after each: Claude Code (`native`, not blocked, not installed) → `apply_native` (+ the `market_marketplace` row when created); shared skills (any non-Claude client planned `skills_only`) → `install_locked` each delivered skill with `part_of`; on any failure `uninstall_locked` the ones placed (their backups dropped) and every non-Claude client is `failed`; each non-Claude present client → `ClientRecord { delivery: skills_only, status: "partial", skipped: the plan's skipped parts, files: [], edits: [] }`. Row → `managed`. Per-client `ClientResult`: `installed` (Claude native), `partial` (skills only, `skipped` listed), `skipped` (absent → `client_absent`; blocked → its reason; `nothing_yet`), `failed` (message). Overall `MarketOutcome`: `failed` if any client failed; `installed` if any client is installed/partial; else `not_supported`. `inventory_id` = row id, `content_hash` = plugin hash. Already installed with every present client done → `up_to_date`; with present clients missing → those clients only.
  **Uninstall**: per client in reverse order (`remove_native`; skills-only clients have nothing), then `uninstall_locked` each part skill, `release_marketplace` when no other row names it, delete the row → `uninstalled` with per-client `removed` results.
  **Update**: `disabled` → `not_supported` ("Turn it on first, then update."); same hash → `up_to_date`. Claude Code: back up the installed plugin folder through the restore journal when its tree hash differs from the record (`update_backups`), build the new plugin folder and cache in staging, swap them in (old moved to `market/tmp/old-<token>`, deleted after success, swapped back on failure); version unchanged → `installed_plugins.json` untouched; version changed → `Replace [plugins, key]` with the new entry and the old cache folder removed. Shared skills: `update_locked` kept skills, `install_locked` new ones, `uninstall_locked` dropped ones. Record refreshed (commit, hash, version, `installed_at`).
  **Disable / enable**: Claude Code `Replace [enabledPlugins, key]` `false`/`true` (a value already equal writes nothing); each part skill `run_command_locked(toggle::disable|enable)`; row state `disabled`/`managed`; `ClientRecord.enabled` set.
  **Refusals**: a `part_of` skill id in `disable_skill`, `enable_skill`, `remove_skill`, `uninstall_market_skill` → `Unsupported` with Decision 9's message.
  CLI: `market install|update|uninstall <plugin-id>` call these with `desc` from `describe` on the pinned snapshot; `scenery local disable|enable plugin:shared:<n>@scn-…` (and `plugin:claude-code:<n>@scn-…` when a `market_plugin` row exists for that key) → `set_market_plugin_enabled`; `local remove` of either → `uninstall_market_plugin` (result mapped to `removed`). Results' messages are `~`-masked.

- [ ] **Step 1: Write the failing tests** in `market_plugin_tests.rs` (temp home with `~/.claude` and `~/.codex`; proof fixture repo):
```rust
#[test] fn install_claude_native_and_codex_skills_only() { /* claude-code installed; codex partial, skipped [command, agent, hook, mcp_server: not_yet]; cursor/gemini-cli skipped client_absent; ~/.agents/skills/proof-skill exists, no ~/.claude/skills/proof-skill; row managed */ }
#[test] fn without_other_clients_no_shared_skill_is_placed() {}
#[test] fn skill_installed_alone_is_left_alone() { /* ~/.agents/skills/proof-skill user dir -> bytes unchanged, codex partial with proof-skill skipped installed_alone, claude native still has it */ }
#[test] fn existing_enabled_key_not_ours_blocks_claude_only() { /* settings enabledPlugins {"scn-proof@scn-…": false} -> claude skipped name_in_use, settings bytes unchanged; codex partial */ }
#[test] fn findings_without_accept_write_nothing() {}
#[test] fn settings_rewritten_after_write_fails_claude_and_reverses() { /* claude failed with the quit message; codex partial; no Claude file left; result failed, exit path 1 */ }
#[test] fn shared_skill_failure_fails_every_other_client_and_keeps_claude() {}
#[test] fn crash_after_each_step_is_undone_by_the_next_command() { /* for step in 1..=5 after_step returns Crash, and a crash after each part skill: the next market command -> home identical to before install, no rows */ }
#[test] fn second_plugin_from_same_repo_shares_marketplace_and_last_uninstall_releases_it() {}
#[test] fn uninstall_reverses_everything() { /* settings/known/installed byte-identical to before; part skill rows removed with backups; no market_plugin or market_marketplace row */ }
#[test] fn install_again_finishes_new_clients_only() { /* install with only ~/.claude, then mkdir ~/.codex, install -> codex partial, claude untouched (file mtimes unchanged) */ }
#[test] fn update_same_hash_is_up_to_date() {}
#[test] fn update_same_version_new_content_swaps_cache() { /* cache/<m>/scn-proof/1.0.0 holds new content; installed_plugins.json bytes unchanged */ }
#[test] fn update_without_version_moves_to_new_cache_dir() { /* scn-proof-root: version = new hash prefix, installed_plugins entry replaced, old cache dir gone */ }
#[test] fn update_of_edited_plugin_folder_keeps_a_backup() {}
#[test] fn update_of_disabled_plugin_is_not_supported() {}
#[test] fn disable_and_enable_flip_claude_and_move_part_skills() { /* off: enabledPlugins value false, ~/.agents/skills/proof-skill gone (moved to data/disabled); on: back, still no ~/.claude/skills link */ }
#[test] fn part_skill_refuses_direct_toggle_and_remove() {}
```
`market_tests.rs`: `install_plugin_json_has_client_results`, `uninstall_plugin_json`, `plan_after_install_shows_installed`. `local_tests.rs`: `local_disable_market_plugin_id_routes_to_plugin`, `local_remove_market_plugin_uninstalls`, `claude_code_alias_id_routes_too`.

- [ ] **Step 2: Run to verify they fail**
Run: `cargo test -p scenery-daemon market_plugin && cargo test -p scenery-cli market local`
Expected: FAIL to compile.

- [ ] **Step 3: Implement** the Produces list. `toggle::enable` and `market_install` read `part_of` from the row/request; `run_command` keeps taking the lock and delegates to `run_command_locked`.

- [ ] **Step 4: Run to verify they pass**
Run: `cargo test -p scenery-daemon managed_paths::local && cargo test -p scenery-daemon plugin_marketplace && cargo test -p scenery-cli --test local_footprint --test market_footprint && cargo test -p scenery-cli market local`
Expected: PASS (phase 1 and free-mode suites unchanged).

- [ ] **Step 5: Commit**
```bash
git add crates/scenery-daemon/src/managed_paths/local/ crates/scenery-daemon/src/market/ crates/scenery-cli/src/
git commit -m "market: install, update, uninstall, turn off and on a whole plugin for every client"
```

---

### Task 5: Restore, inventory as one item, paid-path skips, app fixtures

**Files:**
- Modify: `crates/scenery-daemon/src/managed_paths/local/restore.rs`, `restore_tests.rs`
- Modify: `crates/scenery-daemon/src/managed_paths/inventory.rs`, `inventory_tests.rs`
- Modify: `crates/scenery-daemon/src/managed_paths/scanner.rs` (+ the reconciler call in `managed_paths/mod.rs` that passes the skip set), `migrator_tests.rs`
- Modify: `crates/scenery-cli/src/status.rs` (`managed.plugins` counts `market_plugin` rows), `status_tests.rs`
- Modify: `crates/scenery-cli/tests/app_contract.rs`; Create: `apps/macos/Fixtures/runner/market-plan.json`, `market-install-plugin.json`, `inventory-market-plugin.json`, `local-disable-market-plugin.json`; regenerate `manifest.json`, `market-*.json`, `local-restore-market.json`
- Modify: runner `CLAUDE.md` (new section "Cross-client plugins (free mode, phase 2 part 1)")

**Interfaces:**
- Consumes: Task 4 `market_plugin_installs`, `market_marketplaces`, `remove_native`, `release_marketplace`.
- Produces:
  - Restore: `restore_all_with` partitions kinds `market_plugin` and `market_marketplace` out before the unknown-kind check. Order: market plugin rows (each: `remove_native` for its Claude Code record, result `removed` "Installed from <repo>; removed from every client."; set-aside paths join `set_aside`; the row is deleted; its part skill rows are then restored by the existing `restore_market` in the skills loop), then skills as today, then marketplace rows (`release_marketplace`, row deleted, no result line unless it fails). A `pending` plugin row is undone as recovery does.
  - Inventory: the Claude Code collector's item whose `marketplace` is a recorded market marketplace and whose key has a `market_plugin` row is dropped; `skill:shared:*` items whose row has `part_of` are dropped; one item per `market_plugin` row is added:
    ```json
    {"id": "plugin:shared:<name>@scn-<o>-<r>", "kind": "plugin", "client": "shared", "name": "<name>",
     "path": "~/.claude/plugins/marketplaces/scn-<o>-<r>/plugins/<name>" | "", "content_hash": "<plugin hash>",
     "state": "managed" | "disabled", "enabled": true | false, "marketplace": "scn-<o>-<r>", "protected": false, "paid_only": false,
     "check": <check_tree of the Claude Code plugin folder when present, else of the part skills merged, else not checked>,
     "source": {"origin": "local_market", "repo": "<o>/<r>", "commit": "<sha>", "item_id": "market:<o>/<r>:plugin:<name>"},
     "clients": [{"client": "claude-code", "result": "installed" | "partial", "enabled": true, "path": "~/…" | null,
                  "skipped": [{"kind": "command", "name": "edit", "reason": "not_yet"}]}],
     "parts": {"skills": ["proofread"], "commands": ["edit"], "agents": [], "hooks": 0, "mcp_servers": ["srv"]}}
    ```
    `clients` and `parts` are `skip_serializing_if` empty/none on every other item, so schema stays 1 and existing fixtures stay byte-identical.
  - Migration: `scan_plugin_marketplaces(plugins_dir, skip: &HashSet<String>)` skips marketplace folders named in `skip`; the reconciler passes `market_marketplaces(conn)` names.
  - Fixtures: the `market_home` gets `~/.claude/settings.json` (`{"theme": "dark"}`) and an empty `~/.codex/`; the mock repo's `writing` plugin gains `plugins/writing/.claude-plugin/plugin.json` (`{"name": "writing", "version": "1.0.0"}`) and `plugins/writing/.mcp.json` (one server `lint`, command `npx -y lint-mcp`). Recorded after `inventory-market.json` (so `proofread` is already installed alone):

| file | argv | exit |
|---|---|---|
| `market-plan.json` | `market plan market:scenery-fixtures/market-demo:plugin:writing --json` | 0 |
| `market-install-plugin.json` | `market install market:…:plugin:writing --json` | 0 |
| `inventory-market-plugin.json` | `inventory --json` | 0 |
| `local-disable-market-plugin.json` | `local disable plugin:shared:writing@scn-scenery-fixtures-market-demo --json` | 0 |
| (not saved) | `local enable plugin:shared:writing@scn-scenery-fixtures-market-demo --json` | 0 |

  The plugin stays installed through `market-remove.json` and `local-restore-market.json`, which now also show it removed.

- [ ] **Step 1: Write the failing tests**
`restore_tests.rs`:
```rust
#[test] fn restore_removes_market_plugin_from_every_client() { /* settings/known/installed byte-identical to before install; ~/.agents/skills part skills gone; no rows; result removed */ }
#[test] fn restore_creates_no_file_that_was_absent_and_deletes_files_it_created() {}
#[test] fn restore_sets_aside_edited_plugin_folder() {}
#[test] fn restore_with_settings_now_symlinked_fails_that_plugin_and_keeps_data() { /* user replaced settings.json by a symlink after install -> result failed, nothing written through the link, data dir kept */ }
#[test] fn restore_disabled_market_plugin() {}
```
`inventory_tests.rs`: `market_plugin_is_one_item_with_clients`, `claude_collector_item_for_market_plugin_is_replaced`, `part_skills_are_folded_into_the_plugin`, `other_items_have_no_clients_or_parts_keys`.
`migrator_tests.rs`: `migration_skips_market_marketplace`. `status_tests.rs`: `market_plugin_counts_as_managed_plugin`.
`app_contract.rs`: assert per step: plan `results[0].result == "planned"`, `plan.clients[0].summary == "everything"`, `plan.clients[1]` (codex) `summary == "skills_only"` with `proofread` `installed_alone`, `plan.clients[0].starts_mcp[0].command == "npx -y lint-mcp"`; install `results[0].clients` has `claude-code` `installed` and `codex` `partial`; `item(inv, "plugin:shared:writing@scn-scenery-fixtures-market-demo")["clients"]` length 2 and no `plugin:claude-code:writing@…` item; disable result `off`; restore leaves `~/.claude/settings.json` equal to `{"theme": "dark"}` bytes.

- [ ] **Step 2: Run to verify they fail**
Run: `cargo test -p scenery-daemon restore_ market_plugin_is_one_item migration_skips && cargo test -p scenery-cli market_plugin_counts && cargo test -p scenery-cli --test app_contract`
Expected: FAIL.

- [ ] **Step 3: Implement** the Produces list; regenerate with `SCENERY_UPDATE_APP_FIXTURES=1 cargo test -p scenery-cli --test app_contract`, review the diff (inventory/local/status fixtures unchanged; market fixtures change only where the `writing` plugin is now available and installed), write the `CLAUDE.md` section (commands, ids, records, plan and result JSON, the editor contract, proof version, restore).

- [ ] **Step 4: Run to verify they pass**
Run: `cargo test --workspace && cargo clippy --all-targets -- -D warnings && cargo fmt --check`
Expected: PASS.

- [ ] **Step 5: Commit**
```bash
git add crates/ apps/macos/Fixtures/runner/ CLAUDE.md
git commit -m "market: restore reverses plugin installs, inventory lists a market plugin as one item, app fixtures"
```

---

### Task 6: App model: plan, plugin install, per-client results, one-row plugin actions

**Files:**
- Create: `apps/macos/Sources/SceneryKit/Models/PluginPlan.swift`, `Market/PluginCardPresentation.swift`
- Modify: `Models/MarketReport.swift` (`plan`, `MarketResult.clients`, `InstalledInfo.missingClients`), `Models/Inventory.swift` (`clients`, `parts`), `Runner/MarketClient.swift`, `Runner/ProcessRunnerClient.swift`, `App/AppModel.swift`, `App/AppModel+Market.swift`, `Market/CatalogPresentation.swift`, `Results/RowPresentation.swift`, `Results/DetailPresentation.swift`, `Copy.swift`
- Test: `apps/macos/Tests/SceneryKitTests/PluginPlanTests.swift`, `MarketModelTests.swift`, `ResultsModelTests.swift`, `Support/FakeMarketClient.swift`

**Interfaces:**
- Consumes: Task 5 fixtures; phase 1 `MarketClient`, `CatalogPresenter`, `CatalogDetail`, `.installFindings`, `rememberAccepted`.
- Produces:
  ```swift
  public enum ClientID: String, Codable { case claudeCode = "claude-code", codex, cursor, geminiCli = "gemini-cli", unknown }   // decodeOrUnknown
  public struct PluginPlan: Codable, Equatable { itemId, name, version, repo, commit, contentHash: String; check: CheckResult; clients: [ClientPlan] }
  public struct ClientPlan: Codable, Equatable { client: ClientID; present: Bool; delivery: String; summary: PlanSummary; parts: [PartPlan];
      runsHooks: [HookPart]; startsMcp: [McpPart]; blocked: Blocked?; installed: Bool }
  public enum PlanSummary: String, Codable { everything, someParts = "some_parts", skillsOnly = "skills_only", nothingYet = "nothing_yet", notOnThisMac = "not_on_this_mac", blocked, installed, unknown }
  public struct PartPlan: Codable, Equatable { kind, name, delivery: String; reason: String?; note: String? }
  public struct HookPart: Codable, Equatable { event: String; commands: [String] }
  public struct McpPart: Codable, Equatable { name, command: String }
  public struct Blocked: Codable, Equatable { reason, message: String }
  public struct ClientResult: Codable, Equatable { client: ClientID; result: String; reason: String?; message: String; skipped: [PartPlan] }
  public struct InventoryClient: Codable, Equatable { client: ClientID; result: String; enabled: Bool; path: String?; skipped: [PartPlan] }
  public struct PluginParts: Codable, Equatable { skills, commands, agents: [String]; hooks: Int; mcpServers: [String] }
  // MarketReport.plan: PluginPlan? ; MarketResult.clients: [ClientResult] (default []) ; InventoryItem.clients: [InventoryClient]?, parts: PluginParts?
  // MarketClient gains: func marketPlan(_ itemID: String) async throws -> MarketCommandResult   // argv ["market","plan",id,"--json"], localTimeout
  public struct ClientLine: Equatable, Identifiable { id: ClientID; title: String; status: String; detail: [String] /* muted lines: skipped parts with reason */; discloses: [String]; muted: Bool }
  public enum PluginCardPresenter {
      static func planLines(_ p: PluginPlan) -> [ClientLine]          // the install card
      static func resultLines(_ r: [ClientResult]) -> [ClientLine]    // right after install
      static func installedLines(_ c: [InventoryClient]) -> [ClientLine] // the installed row's detail page
  }
  ```
  `ClientLine.status` from summary: `everything` → `planEverything`; `skills_only` → `planSkillsOnly`; `some_parts` → the delivered part kinds joined; `nothing_yet` → `planNothingYet`; `not_on_this_mac` → `planNotOnThisMac` (`muted`); `blocked` → the runner's `blocked.message`; `installed` → `planInstalled`. `detail`: one muted line per skipped kind with its reason (`partNotYet`, `partInstalledAlone` naming the skill, `partNoClientSupport`), Cursor's unconfirmed note. `discloses`: `planRunsHooks` (count) and `planStartsMcp` (name and command) per server.
  AppModel: `@Published private(set) var pluginPlan: PluginPlan?` (loaded by `showCatalogDetail(id)` for plugin items via `marketPlan`, cleared by `closeDetail()`), `@Published private(set) var pluginResults: [String: [ClientResult]]` (item id → last install/update result, in memory); `func installPlugin(_ itemID: String) async` (`marketInstall([id], acceptFindings: false)`; `has_findings` → `.installFindings` with the plan's check; confirm → `acceptFindings: true` and `rememberAccepted(inventoryId, contentHash)`); `func updatePlugin(_ itemID: String) async`; then `marketList()` and one `runner.inventory()`. The catalog row's Install on a plugin calls `showCatalogDetail` (the card is the confirmation); plugins are never `selectable` for bulk install.
  Installed table: `RowPresentation.actions` for `kind == .plugin && client == "shared"`: `managed` → `[.turnOff, .remove]`, `disabled` → `[.turnOn, .remove]`; `.update` added when the market report's catalog item for `source.itemId` is `update_available`, `.finishInstall` when its `installed.missingClients` is non-empty. Turn off / on use the existing `local disable|enable` with the row's id; Remove calls `marketUninstall([source.itemId])`; Update calls `updatePlugin`; Finish install calls `installPlugin`. The state text for a shared plugin drops `stateListedOnly`. `DetailPresentation` gains `clientLines: [ClientLine]` (from `installedLines`) and `parts: [LabelledCount]`; the "Installed in" list for a shared plugin is replaced by these lines.
  Copy keys (exact text): `pluginCardTitle` "Install for every client", `pluginInstall` "Install", `planEverything` "Everything", `planSkillsOnly` "Skills only for now", `planNothingYet` "Nothing yet", `planNotOnThisMac` "Not on this Mac", `planInstalled` "Installed", `partNotYet` "%@: not yet in this client", `partInstalledAlone` "%@: you already have this skill; Scenery leaves it as it is", `partNoClientSupport` "%@: this client has no such feature", `partUnconfirmed` "Skills: this client reading the shared skills folder is not yet confirmed", `planRunsHooks` "Runs %d hooks", `planRunsOneHook` "Runs 1 hook", `planStartsMcp` "Starts MCP server %@: %@", `pluginResultFailed` "Failed: %@", `pluginResultPartial` "Skills only for now", `pluginResultInstalled` "Installed", `pluginFinishInstall` "Finish install", `pluginUpdate` "Update", `pluginPartsCommands` "Commands", `pluginPartsAgents` "Agents", `pluginPartsHooks` "Hooks", `pluginPartsMcp` "MCP servers", `pluginPartKindSkills` "Skills", `pluginPartKindCommands` "Commands", `pluginPartKindAgents` "Agents", `pluginPartKindHooks` "Hooks", `pluginPartKindMcp` "MCP servers".

- [ ] **Step 1: Write the failing tests**
```swift
struct PluginPlanTests {
    @Test func plan_fixture_decodes() async throws { /* market-plan.json: plan.clients.count == 4, clients[0].summary == .everything, codex .skillsOnly */ }
    @Test func install_fixture_has_client_results() async throws {}
    @Test func inventory_market_plugin_is_one_shared_item() async throws { /* one item kind .plugin client "shared", clients.count == 2 */ }
    @Test func plan_lines_name_disclosures_and_skips() async throws { /* claude line discloses "Starts MCP server lint: npx -y lint-mcp"; codex detail contains "proofread: you already have this skill…" and "Commands: not yet in this client" */ }
    @Test func absent_client_line_is_muted() async throws {}
    @Test func unknown_summary_and_client_decode_as_unknown() async throws {}
}
// MarketModelTests
@Test func opening_a_plugin_loads_its_plan() async throws { /* FakeMarketClient.calls contains plan(id); model.pluginPlan == fixture */ }
@Test func catalog_install_on_plugin_opens_detail_not_install() async throws {}
@Test func install_plugin_with_findings_asks_then_accepts() async throws {}
@Test func install_plugin_stores_client_results_and_rescans_once() async throws {}
@Test func plugins_are_not_bulk_selectable() async throws {}
// ResultsModelTests
@Test func shared_plugin_row_offers_turn_off_and_remove() async throws {}
@Test func shared_plugin_row_offers_update_when_catalog_says_so() async throws {}
@Test func shared_plugin_remove_uses_market_uninstall() async throws {}
@Test func adoption_turns_off_failing_market_plugin_unless_accepted() async throws {}
```
Add each new `CopyKey` to the `CopyTests` checks.

- [ ] **Step 2: Run to verify they fail**
Run: `cd apps/macos && scripts/test.sh --filter "PluginPlan|Market|Results"`
Expected: FAIL to build.

- [ ] **Step 3: Implement** the Produces list.

- [ ] **Step 4: Run to verify they pass**
Run: `cd apps/macos && scripts/test.sh`
Expected: PASS (all suites).

- [ ] **Step 5: Commit**
```bash
git add apps/macos/Sources/SceneryKit apps/macos/Tests
git commit -m "app: plugin plan per client, whole-plugin install with per-client results, one-row market plugin"
```

---

### Task 7: App views: install card, results, installed plugin page, snapshots

**Files:**
- Create: `apps/macos/Sources/SceneryApp/Views/Market/PluginInstallCard.swift`, `Views/Market/ClientLinesView.swift`
- Modify: `Views/Market/CatalogDetailView.swift` (card for plugins; results after install), `Views/Market/CatalogRowView.swift` (Install on plugin rows), `Views/ItemDetailView.swift` (client lines and parts for a shared plugin; Update / Finish install buttons), `Snapshot/SnapshotRenderer.swift`

**Interfaces:**
- Consumes: Task 6 `PluginCardPresenter`, `ClientLine`, model API, Copy keys.
- Produces (views only):
  - `ClientLinesView(lines: [ClientLine])`: one row per line: client icon (SF Symbol `app.connected.to.app.below.fill` for every client; no brand marks), title, status; `detail` lines below in muted secondary text; `discloses` lines with a small `exclamationmark.circle` (orange, never green); a `muted` line is dimmed entirely.
  - `PluginInstallCard` (`.scnCard`): `pluginCardTitle`; findings above it with the phase 1 findings view and "Install anyway" when the plan's check has findings; `ClientLinesView(planLines)`; one primary `pluginInstall` button (disabled while busy or when no client would get anything). After an install, the card shows `ClientLinesView(resultLines)` instead.
  - `CatalogDetailView` for a plugin: the card replaces phase 1's `catalogPluginLater` line; its member skills stay listed below (each still installable alone).
  - `ItemDetailView` for `kind == .plugin && client == "shared"`: `ClientLinesView(clientLines)`, the parts counts, the source line, and buttons Turn off / Turn on, Remove, Update, Finish install as the row offers them.
  - Snapshot scenarios (names fixed): `market-detail-plugin-card`, `market-detail-plugin-card-findings`, `market-detail-plugin-results`, `market-detail-plugin-blocked` (Claude Code already has it), `detail-installed-market-plugin`, `detail-installed-market-plugin-update`, `results-market-plugin-row`, built from `market-plan.json`, `market-install-plugin.json`, `inventory-market-plugin.json` and a blocked variant of the plan made in the renderer.

- [ ] **Step 1: Write the failing test**: register the seven scenario names in `SnapshotRenderer` (so `scripts/snapshots.sh` fails on a missing view) and add `@Test func shared_plugin_detail_has_client_lines()` to `SelectionDetailTests` (`DetailPresentation.clientLines.count == 2` for the fixture row).

- [ ] **Step 2: Run to verify it fails**
Run: `cd apps/macos && scripts/test.sh --filter SelectionDetailTests && swift build`
Expected: FAIL (views/scenarios missing).

- [ ] **Step 3: Implement** the views above.

- [ ] **Step 4: Verify**
Run: `cd apps/macos && scripts/test.sh && scripts/snapshots.sh "$TMPDIR/scn-snaps" && scripts/test_build_app.sh`
Expected: tests PASS; every scenario renders light and dark at both sizes with no "skipped" line; review the PNGs: four client lines, "Not on this Mac" dimmed, the MCP server's command readable at minimum width, nothing green.

- [ ] **Step 5: Commit**
```bash
git add apps/macos/Sources apps/macos/Tests
git commit -m "app: install for every client card, per-client results, installed plugin page"
```

---

### Controller step (not an implementer task): dev Mac check before step 3

After Task 7, on the dev Mac with a throwaway `HOME` (as in the Task 3 proof): `market add` the mock or a real public repo with a plugin (`anthropics/skills` is the root-source case), `market plan`, `market install`, then the same read-only Claude Code commands as the proof (`plugin list --json`, `plugin details`) to confirm the full install path (not only the writer) loads; `local disable` and `plugin list --json` shows it disabled; `local restore --json` and `diff` of the three Claude Code files against their pre-install copies is empty. Record results on the board card. The VM runs with real multi-client plugins are design build step 5, a later plan.
