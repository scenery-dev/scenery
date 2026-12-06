# Repo Marketplace, Phase 1 (skills from linked GitHub repos) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** In free mode, a user links a public GitHub repo, sees its plugins and skills as a catalog, and installs, updates and uninstalls single skills (including skills that live inside plugins) for every client, all undone by Restore original setup; the Mac app shows this as a Marketplace.

**Architecture:** A new `scenery market` command group in the runner. `scenery_daemon::market` owns input parsing, the HTTPS fetcher (two allow-listed hosts, behind a `RepoFetcher` trait), the catalog builder and the on-disk store (`<data>/market/`). Installing a skill reuses free mode's managed-skill layout and records (`managed_paths::local::market_install`), so turn off, turn on, `local remove`, the paid-path skips and restore already know the skill; the market provenance rides in the `local_items` row. The app adds a `MarketClient` beside `RunnerClient`, a cached catalog, and a Marketplace sidebar group with an Add repository sheet, catalog table, catalog detail page and findings sheet built from the existing table, detail and sheet components.

**Tech Stack:** Rust (workspace crates `scenery-core`, `scenery-manifest`, `scenery-daemon`, `scenery-cli`; existing `reqwest` blocking, `tar`, `flate2`, `fs2`, `rusqlite`, dev-dep `mockito`), Swift 5 mode SwiftPM package `apps/macos` (SwiftUI + AppKit, swift-testing via `scripts/test.sh`), POSIX `sh` for the VM step.

**Spec:** `docs/superpowers/specs/2026-12-04-repo-marketplace-design.md` (phase 1 only: build order steps 2, 3, 5 skills-only, 6). Also read the runner `CLAUDE.md` sections "Inventory", "Free local mode, plan 2", "plan 3" and "Scenery for Mac app".

## Decisions this plan makes where the spec is open or conflicts with the code

1. **Marker origin stays `local_managed`.** The spec says installs get "their own origin (`local_market`)" and journal entries carry it. Every paid-path skip (pusher, drift, discoveries, merge, rollback, share, `scenery uninstall`'s journal replay, `only_free_mode_data`, `db_ownership_in`, `is_local_entry`) keys on `local_managed` in about 15 files. A market install therefore writes a `local_managed` marker row and `local_managed` journal entries, and the market identity lives in the `local_items` row's record as `MarketProvenance { origin: "local_market", … }` plus `detail.market_item` on journal entries. Same skips, no paid-path edits.
2. **Hand-over skips market skills.** A signed-in daemon's hand-over would otherwise register a third-party repo's skill as the user's own private skill. Market rows stay free-mode (they keep working locally). Product owner to confirm.
3. **Claude Code link only.** Free mode's disable, enable, remove and restore know only the `~/.claude/skills/<slug>` link; the spec's "and Antigravity when its folder exists" would need all of them changed. Phase 1 links Claude Code only, as `local manage` does (Cursor, Codex, Gemini CLI read `~/.agents/skills` natively).
4. **One API request pins the commit:** `GET /repos/{o}/{r}/commits/HEAD` with `Accept: application/vnd.github.sha` (HEAD is the default branch). Rate limited → result `rate_limited` with GitHub's reset time; no fallback.
5. **Restore removes, never deletes edits.** A market skill whose tree hash still equals its installed hash is deleted with its link, marker row and row. An edited one moves to `~/Scenery-restored/<slug>` (reported in `set_aside`). Then `<data>/market/` is deleted, also when `presence` is `none` (linked repos but nothing installed).
6. **Update of an edited skill proceeds** with a backup of the current tree (journaled, named by the row), and the message says where the edits are. Update of a turned-off skill is `not_supported` ("Turn it on first").
7. **Symlinks in a repo are skipped, not fatal:** `market add` succeeds; a skill whose folder held a skipped link is `not_supported` (`reason: "has_symlink"`). `..`, absolute paths and device/FIFO entries fail the whole add.
8. **The app caches the last market report** in its own folder (`market-list.json`), so launch still runs nothing; Get started / Refresh run `market list` (offline) after the adoption run.
9. **The Marketplace shows only on the results screen** (where the sidebar exists), i.e. after Get started.

## Global Constraints

- "There should be no outside dependency on the host system." Shipped code uses only what stock macOS ships plus the bundled runner: no git, no `claude` CLI, no new crates (use the workspace's `reqwest`, `tar`, `flate2`, `fs2`, `serde_yaml` via `scenery-manifest`; `mockito` is already a dev-dependency of `scenery-daemon` and `scenery-cli`).
- Network only on a user-triggered `market add`, `market refresh` or `market update`; `update` re-downloads nothing in phase 1 (it installs the last refreshed snapshot), so in practice only `add` and `refresh` touch the network. HTTPS only; hosts allow-listed to `api.github.com` and `codeload.github.com`; no auth; redirects followed only to those hosts (max 5).
- `scenery inventory` and `scenery local …` stay network-free; `tests/inventory_footprint.rs`, `tests/local_footprint.rs`, `tests/status_footprint.rs` keep passing unchanged. `market list`, `install`, `uninstall`, `remove` make no network call. Launching the app runs nothing and writes nothing.
- Caps: 50 MB download, 2000 files, 200 MB unpacked; regular files and directories only (no symlinks, no submodules); path traversal impossible.
- Free mode only: with `presence == full_runner` every `market` command returns the existing refused result (`"Scenery is already managing this Mac"`, exit 2) and the app hides the Marketplace.
- The user owns their security: findings never block. `market install`/`update` refuse an item with findings (`has_findings`, exit 3) unless `--accept-findings`; the app shows the findings and "Install anyway".
- Name clash: an existing skill of the same name is left alone; nothing is replaced (`name_taken`, exit 3).
- Restore original setup returns the Mac to its pre-Scenery state: market-installed skills are removed and the `market/` folder (snapshots and source list) is deleted.
- Never "safe" or "clean" in runner output or app copy; no findings is "no known indicators".
- Paths in JSON are `~`-masked; no hostname or OS username.
- Tests never touch the real home or the real network: runner tests use a temp `HOME` and either a `mockito` server or a fake `RepoFetcher`. The binary reads `SCENERY_MARKET_TEST_ORIGIN` **only in debug builds** (`#[cfg(debug_assertions)]`) and only when it is exactly `http://127.0.0.1:<port>`; release builds compile the read out. No user-facing flag changes the hosts.
- App: tests only via `apps/macos/scripts/test.sh`; every string in the `Copy` table; macOS 12 floor; no third-party Swift packages; reuse `Theme`, `SceneryApp/Style/*`, `ItemRowView`/`StateControlView`/`FailIcon`/`TriStateCheckbox`, the detail page layout and `scnSheet()`; new actions get a toolbar or View-menu item following the Back / Refresh pattern; run `apps/macos/scripts/snapshots.sh` after view changes.
- Rust: `cargo clippy --all-targets -- -D warnings` and `cargo fmt --check` clean before each commit.
- Commits go to branch `repo-marketplace` in worktree `../scenery-worktrees/repo-marketplace`; no Claude co-author or session trailers; never commit weekdays 9am–5pm ET. No runner version bump in this plan.

## Review Focus

1. **A repo with thousands of `SKILL.md` files** (or over 2000 files). Expected: over 2000 files fails `add` with a plain "too large" message and writes nothing; up to the cap, the catalog lists at most 1000 skills and 500 plugins with `truncated: true` and the found counts. (Task 1 `rejects_more_than_2000_files`; Task 2 `catalog_caps_skills_at_1000`.)
2. **Duplicate skill folder names in one repo** (`plugins/a/skills/notes`, `plugins/b/skills/notes`) and a name that already exists on the Mac. Expected: both listed with distinct ids; installing one makes the other `name_taken`; a user's own `notes` is never replaced. (Task 2 `duplicate_names_get_distinct_ids`; Task 4 `second_item_with_same_name_is_name_taken`, `existing_user_skill_is_left_alone`.)
3. **A skill folder name that is not a valid single path component or install name** (`skills/..`, a root `SKILL.md`, `skills/My Skill`, names starting with `.`). Expected: listed `not_supported` with `reason: "invalid_name"`, never installable, never joined into a path. (Task 2 `invalid_install_names_are_not_supported`.)
4. **`marketplace.json` with object or command sources, explicit `skills` lists, two plugins both at `"./"`, or malformed JSON** (the real `anthropics/skills` layout). Expected: object GitHub/url/git-subdir sources listed `not_supported` with `external` filled; npm/command sources `not_supported` `unsupported_source`; explicit `skills` lists decide membership; malformed JSON gives a warning and a skills-only catalog. (Task 2 `marketplace_source_forms`, `explicit_skills_lists_decide_membership`, `malformed_marketplace_is_a_warning`.)
5. **The network misbehaves or the repo changes**: 404 (missing or private), 403/429 rate limit, a redirect to another host, a tarball with a symlink or `..`, and the branch moving between `add` and `install`. Expected: `repo_not_found` "not found or private"; `rate_limited` with the reset time; off-host redirect refused; symlink skipped and its skill `not_supported`, `..` fails the add with nothing written; install installs the pinned snapshot with zero requests, and only `refresh` shows `update_available`. (Task 1 `pin_404_is_repo_not_found`, `pin_rate_limited_reports_reset`, `redirect_off_host_is_refused`, `tarball_symlink_is_skipped`, `tarball_parent_dir_fails`; Task 4 `install_uses_pinned_snapshot_without_network`.)

---

### Task 1: Fetching layer: repo input, allow-listed fetcher, GitHub tarball unpack

**Files:**
- Modify: `crates/scenery-core/src/safe_unpack.rs` (add the GitHub variant; leave `unpack_cskill_archive` untouched), `crates/scenery-core/src/safe_unpack_tests.rs`
- Create: `crates/scenery-daemon/src/market/mod.rs`, `market/input.rs`, `market/input_tests.rs`, `market/fetch.rs`, `market/fetch_tests.rs`
- Modify: `crates/scenery-daemon/src/lib.rs` (`pub mod market;`)

**Interfaces:**
- Consumes: `scenery_core::http::blocking_client_builder()` (never `reqwest::Client::builder()`; `http_tests::no_client_built_outside_this_module` enforces it).
- Produces (core, `scenery_core::safe_unpack`):
  ```rust
  pub const MAX_REPO_DOWNLOAD_BYTES: u64 = 50 * 1024 * 1024;
  pub const MAX_REPO_FILES: usize = 2_000;          // regular files
  pub const MAX_REPO_DIRS: usize = 10_000;
  pub const MAX_REPO_UNPACKED_BYTES: u64 = 200 * 1024 * 1024;
  pub struct RepoUnpack { pub files: usize, pub bytes: u64, pub skipped_links: Vec<String> } // '/'-joined, top folder stripped
  #[derive(Debug, thiserror::Error)]
  pub enum RepoUnpackError { TooManyFiles, TooManyDirs, TooBig, Unsafe(String), Io(String) }
  pub fn unpack_github_tarball(archive: &Path, dest: &Path) -> Result<RepoUnpack, RepoUnpackError>;
  ```
  Rules: always strip the first component (GitHub's `<repo>-<sha>/`), and every entry must share it (`Unsafe("not a GitHub tarball")` otherwise); skip pax global and per-entry extension headers; symlink and hard-link entries are skipped and recorded; char/block/FIFO entries, `..`, roots and prefixes are `Unsafe`; owner-execute bit honoured like `write_file`; reuse `normal_components`, `ensure_dirs`, `write_file`.
- Produces (daemon, `scenery_daemon::market`):
  ```rust
  // input.rs
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct RepoRef { pub owner: String, pub repo: String }   // as typed, `.git` stripped
  impl RepoRef { pub fn id(&self) -> String /* lowercase "owner/repo" */; pub fn url(&self) -> String /* "https://github.com/<id>" */ }
  #[derive(Debug, PartialEq, Eq)]
  pub enum InputError { Empty, NotGithub, NotARepo }
  pub fn parse_repo_input(raw: &str) -> Result<RepoRef, InputError>;
  // fetch.rs
  pub struct GithubEndpoints { /* api base, codeload base, optional loopback test origin */ }
  impl GithubEndpoints {
      pub fn github() -> Self;      // https://api.github.com, https://codeload.github.com
      pub fn from_env() -> Self;    // debug builds only: SCENERY_MARKET_TEST_ORIGIN=http://127.0.0.1:<port>; else github()
      pub fn is_allowed(&self, url: &reqwest::Url) -> bool;
  }
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub enum FetchError { RepoNotFound, RateLimited { reset_at: Option<String> /* RFC 3339 */ }, TooLarge, Unsafe(String), HostNotAllowed(String), Http(u16), Network(String) }
  pub trait RepoFetcher {
      fn pin(&self, repo: &RepoRef) -> Result<String, FetchError>;                          // 40 lowercase hex
      fn download(&self, repo: &RepoRef, commit: &str, to: &Path) -> Result<u64, FetchError>; // writes the .tar.gz, returns bytes
  }
  pub struct GithubFetcher { /* endpoints + reqwest::blocking::Client */ }
  impl GithubFetcher { pub fn new(endpoints: GithubEndpoints) -> anyhow::Result<Self>; }
  impl RepoFetcher for GithubFetcher {}
  ```
  URLs: `{api}/repos/{owner}/{repo}/commits/HEAD` (header `Accept: application/vnd.github.sha`, `User-Agent: Scenery`), `{codeload}/{owner}/{repo}/tar.gz/{commit}`. Under the test origin: `{origin}/api/repos/...` and `{origin}/codeload/...`. Timeouts: connect 10 s, whole request 120 s. 404 → `RepoNotFound`; 403/429 with `x-ratelimit-remaining: 0` → `RateLimited` (`x-ratelimit-reset` epoch → RFC 3339); `Content-Length` over the cap, or the streamed body passing 50 MB → `TooLarge` (partial file removed).

- [ ] **Step 1: Write the failing tests**

`safe_unpack_tests.rs` (build tarballs with the existing `tar_with`/`add_file`/`add_symlink` helpers, wrapper folder `repo-0123abc/`):
```rust
#[test] fn github_tarball_strips_top_folder() { /* repo-0123abc/skills/a/SKILL.md -> dest/skills/a/SKILL.md; files == 1 */ }
#[test] fn tarball_symlink_is_skipped() { /* repo-x/CLAUDE.md -> AGENTS.md symlink: Ok, skipped_links == ["CLAUDE.md"], dest/CLAUDE.md absent */ }
#[test] fn tarball_parent_dir_fails() { /* repo-x/../evil: Err(Unsafe(_)), nothing outside dest */ }
#[test] fn tarball_mixed_top_folders_fail() { /* a/x and b/y: Err(Unsafe(_)) */ }
#[test] fn rejects_more_than_2000_files() { /* 2001 files: Err(TooManyFiles) */ }
#[test] fn directories_do_not_count_as_files() { /* 1500 dirs + 1500 files: Ok, files == 1500 */ }
#[test] fn unpacked_bytes_over_200_mb_fail() { /* sparse-ish 201 MB of zero files: Err(TooBig) */ }
```
`market/input_tests.rs`:
```rust
#[test] fn parses_supported_forms() {
    for raw in ["owner/repo", "https://github.com/owner/repo", "https://github.com/owner/repo/",
                "https://github.com/owner/repo.git", "github.com/owner/repo", "http://github.com/owner/repo",
                "https://github.com/owner/repo/tree/main/skills/x", "git@github.com:owner/repo.git",
                "/plugin marketplace add owner/repo", "  /plugin marketplace add https://github.com/owner/repo  "] {
        assert_eq!(parse_repo_input(raw).unwrap().id(), "owner/repo", "{raw}");
    }
}
#[test] fn id_is_lowercase_and_url_is_github() { let r = parse_repo_input("Owner/Repo").unwrap(); assert_eq!((r.id(), r.url()), ("owner/repo".into(), "https://github.com/owner/repo".into())); }
#[test] fn rejects_other_hosts_and_junk() {
    assert_eq!(parse_repo_input("https://gitlab.com/o/r"), Err(InputError::NotGithub));
    for raw in ["", "owner", "owner/repo/extra words", "o/..", "../r", "-o/r", "o/r?x=1"] { assert!(parse_repo_input(raw).is_err(), "{raw}"); }
}
```
Owner must match `^[A-Za-z0-9](?:[A-Za-z0-9-]{0,38})$`, repo `^[A-Za-z0-9._-]{1,100}$` and not `.`/`..`.

`market/fetch_tests.rs` (`mockito::Server::new()`, endpoints from a `#[cfg(test)] GithubEndpoints::for_test(&server.url())`):
```rust
#[test] fn pin_reads_sha_body() { /* 200 "0123…(40 hex)" -> Ok(sha); request had Accept application/vnd.github.sha */ }
#[test] fn pin_404_is_repo_not_found() {}
#[test] fn pin_rate_limited_reports_reset() { /* 403 + x-ratelimit-remaining: 0 + x-ratelimit-reset: 1765000000 -> RateLimited{reset_at: Some("2025-12-06T05:46:40Z")} */ }
#[test] fn pin_non_sha_body_is_http_error() {}
#[test] fn download_over_50_mb_is_too_large_and_leaves_no_file() { /* Content-Length 50 MB + 1 */ }
#[test] fn redirect_off_host_is_refused() { /* 302 Location: https://example.com/x -> HostNotAllowed */ }
#[test] fn github_endpoints_allow_only_two_https_hosts() {
    let ep = GithubEndpoints::github();
    assert!(ep.is_allowed(&"https://api.github.com/repos/o/r".parse().unwrap()));
    assert!(ep.is_allowed(&"https://codeload.github.com/o/r/tar.gz/x".parse().unwrap()));
    for u in ["http://api.github.com/x", "https://raw.githubusercontent.com/x", "https://github.com/x", "http://127.0.0.1:1/x"] { assert!(!ep.is_allowed(&u.parse().unwrap()), "{u}"); }
}
#[test] fn test_origin_must_be_loopback_http() { /* from_env_value(Some("http://example.com:80")) == github(); Some("http://127.0.0.1:4000") allows only that origin + the two GitHub hosts */ }
#[cfg(not(debug_assertions))]
#[test] fn release_build_ignores_test_origin() { /* with SCENERY_MARKET_TEST_ORIGIN set, from_env() == github() */ }
```
(`from_env_value(Option<&str>) -> GithubEndpoints` is the pure, `pub(crate)` core of `from_env`.)

- [ ] **Step 2: Run to verify they fail**
Run: `cargo test -p scenery-core safe_unpack && cargo test -p scenery-daemon market::`
Expected: FAIL to compile (`unpack_github_tarball`, `market` not defined).

- [ ] **Step 3: Implement** the signatures above in the named files. `market/mod.rs` declares `pub mod input; pub mod fetch;` (later tasks add more) and re-exports nothing else yet.

- [ ] **Step 4: Run to verify they pass**
Run: `cargo test -p scenery-core safe_unpack && cargo test -p scenery-daemon market:: && cargo test --release -p scenery-daemon market::fetch::tests::release_build_ignores_test_origin`
Expected: PASS (the last command runs exactly 1 test).

- [ ] **Step 5: Commit**
```bash
git add crates/scenery-core/src/safe_unpack*.rs crates/scenery-daemon/src/lib.rs crates/scenery-daemon/src/market/
git commit -m "market: repo input parser, allow-listed GitHub fetcher, GitHub tarball unpack"
```

---

### Task 2: Catalog builder (pure, from an unpacked snapshot)

**Files:**
- Create: `crates/scenery-daemon/src/market/catalog.rs`, `market/catalog_tests.rs`
- Modify: `crates/scenery-manifest/src/skill_md.rs` (+ its tests) to export a lenient reader

**Interfaces:**
- Consumes: `scenery_core::skill_tree::survey(dir).tree_hash`, `scenery_core::basic_check::{check_tree, CheckResult}`, `scenery_core::safe_path::validate_single_component`, `RepoRef` (Task 1).
- Produces:
  ```rust
  // scenery_manifest::skill_md
  pub fn frontmatter_name_description(content: &str) -> (Option<String>, Option<String>); // never errors; non-string values -> None

  // scenery_daemon::market::catalog  (all Serialize + Deserialize, snake_case)
  pub const MAX_CATALOG_SKILLS: usize = 1000;
  pub const MAX_CATALOG_PLUGINS: usize = 500;
  pub struct Catalog { pub items: Vec<CatalogItem>, pub skills_found: usize, pub plugins_found: usize, pub truncated: bool, pub warnings: Vec<String> }
  pub struct CatalogItem {
      pub id: String,                    // "market:<owner>/<repo>:skill:<path>" | "market:<owner>/<repo>:plugin:<name>"; root skill path is "."
      pub kind: String,                  // "skill" | "plugin"
      pub name: String,                  // frontmatter name, else folder name (skills); marketplace/plugin.json name (plugins)
      pub description: Option<String>,
      pub path: String,                  // repo-relative folder, "" for repo root; external plugins ""
      pub install_name: Option<String>,  // skills: the folder name used at ~/.agents/skills/<install_name>
      pub plugins: Vec<String>,          // skills: ids of plugins containing it
      pub content_hash: Option<String>,  // skills: tree hash of the folder; plugins: None
      pub check: CheckResult,            // skills: check_tree(folder); plugins: check_tree(plugin folder), not_checked() when external
      pub state: String,                 // base state: "available" | "not_supported" | "contents_only"
      pub reason: Option<String>,        // "invalid_name" | "has_symlink" | "external_source" | "unsupported_source" | "source_missing" | "plugin_install_later"
      pub source_kind: Option<String>,   // plugins: "folder" | "github" | "url" | "git_subdir" | "other"
      pub external: Option<ExternalSource>,
      pub contents: Option<PluginContents>,
      pub skills: Vec<String>,           // plugins: ids of member skills, in path order
      pub mcp_servers: Vec<String>,      // plugins: server names (detail page lists them first)
      pub installed: Option<InstalledInfo>, // always None from the builder; Task 3 overlays it
  }
  pub struct ExternalSource { pub repo: Option<String>, pub url: Option<String>, pub path: Option<String>, pub sha: Option<String> }
  pub struct PluginContents { pub commands: usize, pub agents: usize, pub skills: usize, pub hooks: usize, pub mcp_servers: usize }
  pub struct InstalledInfo { pub inventory_id: String, pub commit: String, pub content_hash: String, pub accepted_findings: bool, pub state: String /* "managed" | "disabled" */ }
  pub fn build_catalog(repo: &RepoRef, snapshot: &Path, skipped_links: &[String]) -> Catalog;
  ```
- Rules (ported from the backend's `repo_connect_service.discover_repo` and `plugin_import_service.resolve_plugin`):
  - Skills: every folder holding a file named exactly `SKILL.md`; the walk skips `.git`, `.github`, `node_modules` and does not descend into a skill folder once found; other dot-folders (`.claude/skills/x`) are walked. Sorted by path; over 1000 → first 1000, `truncated`.
  - `install_name` = folder name; it must pass `validate_single_component`, match `^[A-Za-z0-9][A-Za-z0-9._-]{0,99}$`; else `not_supported`/`invalid_name` (a root `SKILL.md` uses the repo name as `install_name` and the same rule).
  - A skill folder containing any `skipped_links` path → `not_supported`/`has_symlink`.
  - Plugins: `.claude-plugin/marketplace.json` `plugins[]` (first 500, `truncated`). String `source`: a folder (`./x`, `x`, `./`), normalised; must stay inside the snapshot and exist, else `not_supported`/`source_missing`; `state: "contents_only"`, `reason: "plugin_install_later"`, `source_kind: "folder"`. Object source `{"source":"github","repo":…}` → `github`; `{"source":"url","url":…}` → `url` (GitHub URL fills `external.repo`); `{"source":"git-subdir",…}` → `git_subdir`; anything else (npm, command, unknown) → `other`/`unsupported_source`. Object sources are `not_supported`/`external_source` (GitHub) or `unsupported_source`, never downloaded.
  - No marketplace file but a root `.claude-plugin/plugin.json` → one folder plugin at `""`, named from `plugin.json` `name` or the repo.
  - Membership: a plugin entry's own `skills` array (`["./skills/xlsx", …]`) when present; else every skill under the plugin's folder (longest folder wins when nested). A skill may belong to several plugins.
  - Plugin `contents`: `commands` = `.md` files under `<plugin>/commands/`, `agents` = `.md` under `<plugin>/agents/`, `skills` = member count, `hooks` = event keys in `<plugin>/hooks/hooks.json` plus `plugin.json` `hooks` object, `mcp_servers` = keys of `<plugin>/.mcp.json` `mcpServers` plus `plugin.json` `mcpServers` object.
  - Malformed `marketplace.json`/`plugin.json` → a warning string (`".claude-plugin/marketplace.json could not be read"`) and a catalog without those plugins.

- [ ] **Step 1: Write the failing tests** in `catalog_tests.rs` (fixture trees written into a `tempfile::TempDir`):
```rust
#[test] fn plain_skills_repo() { /* skills/a, skills/b -> 2 skill items, ids "market:o/r:skill:skills/a", state "available", plugins == [] */ }
#[test] fn root_skill_md_uses_repo_name() { /* SKILL.md at root -> id "market:o/r:skill:.", install_name "r" */ }
#[test] fn frontmatter_gives_name_and_description() { /* name: Fancy, description: Does x -> name "Fancy", install_name folder name */ }
#[test] fn duplicate_names_get_distinct_ids() { /* plugins/a/skills/notes + plugins/b/skills/notes -> 2 items, same install_name "notes", different ids */ }
#[test] fn invalid_install_names_are_not_supported() { /* folders "skills/My Skill", "skills/.x", "skills/-x" -> state "not_supported", reason "invalid_name", install_name still reported */ }
#[test] fn skill_with_skipped_link_is_not_supported() { /* skipped_links ["skills/a/ref.md"] -> skills/a has_symlink; skills/b available */ }
#[test] fn catalog_caps_skills_at_1000() { /* 1200 skills -> 1000 items of kind skill, skills_found 1200, truncated */ }
#[test] fn marketplace_source_forms() { /* entries: "./plugins/w" (folder, contents_only), {"source":"github","repo":"x/y","sha":"abc"} (external_source, external.repo "x/y", external.sha "abc"), {"source":"url","url":"https://gitlab.com/x.git"} (unsupported_source), {"source":"npm","package":"p"} (unsupported_source), "../escape" (source_missing) */ }
#[test] fn explicit_skills_lists_decide_membership() { /* anthropics/skills shape: two plugins source "./", skills lists disjoint -> each skill's plugins == [the one listing it] */ }
#[test] fn root_plugin_json_makes_one_plugin() {}
#[test] fn plugin_contents_are_counted() { /* 2 commands, 1 agent, hooks.json with PreToolUse+Stop, .mcp.json with 1 server -> {2,1,n,2,1}, mcp_servers ["srv"] */ }
#[test] fn malformed_marketplace_is_a_warning() {}
#[test] fn content_hash_is_the_tree_hash() { /* equals skill_tree::survey(folder).tree_hash */ }
```
and in `skill_md.rs` tests: `frontmatter_name_description_is_lenient` (no frontmatter, bad YAML, non-string name → `(None, None)`; Scenery-only keys ignored).

- [ ] **Step 2: Run to verify they fail**
Run: `cargo test -p scenery-daemon market::catalog && cargo test -p scenery-manifest frontmatter_name_description`
Expected: FAIL to compile.

- [ ] **Step 3: Implement** `frontmatter_name_description` (reuse `split_frontmatter`) and `build_catalog` per the rules above; add `pub mod catalog;` to `market/mod.rs`.

- [ ] **Step 4: Run to verify they pass** (same commands). Expected: PASS.

- [ ] **Step 5: Commit**
```bash
git add crates/scenery-manifest/src/skill_md.rs crates/scenery-daemon/src/market/
git commit -m "market: catalog of skills and plugins from a repo snapshot"
```

---

### Task 3: Store and `scenery market add | list | refresh | remove`

**Files:**
- Create: `crates/scenery-daemon/src/market/store.rs`, `market/store_tests.rs`; Modify: `market/mod.rs` (`MarketOutcome`, `MarketResult`)
- Create: `crates/scenery-cli/src/market.rs`, `crates/scenery-cli/src/market_tests.rs`
- Modify: `crates/scenery-cli/src/main.rs` (`mod market;`, `Command::Market(market::MarketArgs)`)
- Create: `crates/scenery-cli/tests/market_footprint.rs`

**Interfaces:**
- Consumes: Tasks 1–2; `crate::install::presence::detect`, `RunnerPresence`, `crate::inventory::real_euid`, `scenery_core::atomic_file::write_atomic`, `scenery_core::state::open_read_only_no_new_files`.
- Produces (`scenery_daemon::market::store`):
  ```rust
  pub fn market_dir(root: &Path) -> PathBuf;            // <root>/market
  pub struct MarketLock(/* fs2 exclusive lock on <root>/market/market.lock */);
  pub fn try_lock(root: &Path) -> anyhow::Result<Option<MarketLock>>; // creates market/ (only add/refresh call it before market/ exists)
  #[derive(Serialize, Deserialize)] pub struct StoredSource { pub id: String, pub url: String, pub commit: String, pub fetched_at: String, pub truncated: bool, pub skills_found: usize, pub plugins_found: usize, pub warnings: Vec<String>, pub items: Vec<CatalogItem> }
  pub fn load_sources(root: &Path) -> anyhow::Result<Vec<StoredSource>>;   // missing file -> empty, never creates anything
  pub fn snapshot_dir(root: &Path, source_id: &str, commit: &str) -> PathBuf; // <root>/market/snapshots/<owner>/<repo>/<commit>
  pub enum AddOutcome { Added(StoredSource), Refreshed(StoredSource), UpToDate(StoredSource) }
  pub fn add_or_refresh(root: &Path, repo: &RepoRef, fetcher: &dyn RepoFetcher, now: &str) -> Result<AddOutcome, FetchError>;
  pub fn remove_source(root: &Path, source_id: &str) -> anyhow::Result<bool>; // false: not linked
  pub fn overlay_states(sources: &mut [StoredSource], home: &Path, installs: &[(String /* item_id */, InstalledInfo)]); // reads only the two skill folders
  // market/mod.rs
  #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)] #[serde(rename_all = "snake_case")]
  pub enum MarketOutcome { Added, Refreshed, UpToDate, Removed, Installed, Updated, Uninstalled, HasFindings, NameTaken, Changed, NotSupported, NotFound, RepoNotFound, RateLimited, Refused, Failed }
  #[derive(Debug, Clone, Serialize)]
  pub struct MarketResult { pub id: String, pub result: MarketOutcome, pub message: String, pub inventory_id: Option<String>, pub content_hash: Option<String>, pub findings: Vec<scenery_core::basic_check::Finding> }
  ```
  `add_or_refresh` order: clear `market/tmp/`; `pin`; if the source exists with that commit and its snapshot is present → `UpToDate`; else `download` to `market/tmp/<token>.tar.gz`, `unpack_github_tarball` to `market/tmp/<token>/`, `build_catalog`, rename into `snapshot_dir`, write `market/sources.json` atomically (`{"schema": 1, "sources": [StoredSource…]}`, sorted by id), then delete that source's older snapshot folders and `tmp/`. Any failure leaves `sources.json` and the old snapshot as they were. An `add` of an already linked source behaves as `refresh`.
  `overlay_states` (installs come from Task 4's `market_installs`, an empty slice until then; Task 4 maps each `MarketInstall` to `(provenance.item_id, InstalledInfo)`): skills with base state `available` become `installed` (an install with this `item_id`, `installed` filled), `update_available` (installed and its `content_hash` differs from the item's), or `name_taken` (`~/.agents/skills/<install_name>` or `~/.claude/skills/<install_name>` exists, `symlink_metadata`, and is not this item's install); others keep their base state.
- Produces (CLI, the market JSON contract; `--json` on every command):
  ```json
  {"schema": 1, "command": "add|list|refresh|install|update|uninstall|remove",
   "presence": "none|free_mode|full_runner",
   "sources": [{"id": "owner/repo", "url": "https://github.com/owner/repo", "commit": "<40 hex>",
                "fetched_at": "<RFC 3339>", "truncated": false, "skills_found": 3, "plugins_found": 1,
                "warnings": [], "items": [CatalogItem with state overlaid]}],
   "results": [{"id": "<source or item id>", "result": "<outcome>", "message": "…",
                "inventory_id": "skill:shared:<name>" | null, "content_hash": "<hash>" | null,
                "findings": [Finding…]}]}
  ```
  `sources` is always every linked source as it is after the command (empty with `presence: full_runner`). Outcomes: `added`, `refreshed`, `up_to_date`, `removed`, `installed`, `updated`, `uninstalled`, `has_findings`, `name_taken`, `changed`, `not_supported`, `not_found`, `repo_not_found`, `rate_limited`, `refused`, `failed`.
  Exit codes, in precedence order: 1 any `failed`, `repo_not_found`, `rate_limited`; 3 any `has_findings`, `name_taken`, `changed`; 2 usage error (bad input: message on stderr, nothing on stdout), run as root, or `refused`; 0 otherwise.
  Messages (exact): `repo_not_found` "No public GitHub repository at <id>. It may be private; private repos need Scenery for Teams."; `rate_limited` "GitHub's limit for requests without sign-in is used up. Try again after <HH:MM> UTC." (or "Try again in an hour." with no reset); too large "This repository is too large for Scenery (over 50 MB, 2000 files or 200 MB unpacked)."; usage "Paste a GitHub repository: a github.com link, owner/repo, or a /plugin marketplace add line."; refused reuses `FULL_RUNNER_MSG`.
  ```rust
  pub struct MarketArgs { #[command(subcommand)] pub command: MarketCommand }
  pub enum MarketCommand { Add(InputArgs), List(JsonArgs), Refresh(SourceArgs), Install(ItemArgs), Update(ItemArgs), Uninstall(ItemArgs), Remove(SourceArgs) }
  // InputArgs { input: String, json }  SourceArgs { source: Option<String> /* refresh: all when None; remove: required */, json }
  // ItemArgs { #[arg(required = true)] ids: Vec<String>, #[arg(long)] accept_findings: bool, json }
  pub(crate) struct MarketEnv { pub euid: u32, pub home: PathBuf, pub root: Utf8PathBuf, pub presence: RunnerPresence, pub endpoints: GithubEndpoints }
  pub fn run(args: MarketArgs) -> anyhow::Result<i32>;
  pub(crate) fn run_to(args: MarketArgs, env: &MarketEnv, fetcher: &dyn RepoFetcher, out: &mut dyn Write) -> anyhow::Result<i32>;
  ```
  `main.rs` runs it off the async runtime: `Command::Market(args) => { let code = tokio::task::spawn_blocking(move || market::run(args)).await??; … exit(code) }` (blocking reqwest panics inside `block_on`). `list` and `remove` take no network and never construct a `GithubFetcher`. With nothing linked, `list` prints `"sources": []`, exits 0 and creates nothing (no `market/`, no `state.db`). Every command except `list` holds `MarketLock`; busy → one `failed` result "Another Scenery command is running; try again in a moment."

- [ ] **Step 1: Write the failing tests**

`store_tests.rs` (fake `RepoFetcher` that serves an in-memory tarball and counts calls):
```rust
#[test] fn add_writes_snapshot_and_sources_json() { /* AddOutcome::Added; sources.json schema 1; snapshot_dir exists; tmp/ empty */ }
#[test] fn refresh_same_commit_is_up_to_date_without_download() { /* fetcher.downloads == 1 after add + refresh */ }
#[test] fn refresh_new_commit_replaces_snapshot_and_drops_old() {}
#[test] fn failed_download_keeps_previous_state() { /* sources.json bytes unchanged, old snapshot present */ }
#[test] fn unsafe_tarball_writes_nothing() { /* `..` entry -> Err(Unsafe), no market/sources.json, no snapshots */ }
#[test] fn overlay_marks_name_taken_from_disk() { /* ~/.claude/skills/notes exists -> item notes "name_taken" */ }
#[test] fn remove_source_forgets_and_deletes_snapshot() {}
```
`market_tests.rs` (fixture `MarketEnv`, fake fetcher):
```rust
#[test] fn add_json_envelope() { /* command "add", results[0] {"id":"o/r","result":"added"}, sources[0].items non-empty, exit 0 */ }
#[test] fn bad_input_is_usage_exit_2_with_empty_stdout() {}
#[test] fn full_runner_refuses_every_command() { /* each command: exit 2, result "refused", sources [] , nothing created */ }
#[test] fn root_is_exit_2() {}
#[test] fn repo_not_found_exit_1() {}
#[test] fn rate_limited_exit_1_names_reset_time() {}
#[test] fn list_with_nothing_creates_nothing() { /* root dir absent before and after */ }
#[test] fn second_command_while_locked_fails() {}
```
`tests/market_footprint.rs` (real binary, temp `HOME`, `env_clear`, `mockito` server, `SCENERY_MARKET_TEST_ORIGIN=<server url>`):
```rust
#[test] fn add_then_list_end_to_end() { /* add o/r -> exit 0; list -> same sources; files only under <data>/market */ }
#[test] fn inventory_and_local_never_contact_the_origin() { /* after add: inventory --json, local restore --json (presence none) -> server mocks with .expect(0) for every path */ }
#[test] fn list_and_remove_make_no_request() { /* mocks .expect(0) after add */ }
#[test] fn add_touches_nothing_outside_market_dir() { /* HOME tree before/after equal except <data>/market; no state.db */ }
```

- [ ] **Step 2: Run to verify they fail**
Run: `cargo test -p scenery-daemon market::store && cargo test -p scenery-cli market && cargo test -p scenery-cli --test market_footprint`
Expected: FAIL to compile.

- [ ] **Step 3: Implement** the store, the CLI and the `main.rs` wiring per the Interfaces (`install`/`update`/`uninstall` answer `not_found` "No item with this id; nothing was changed." until Task 4).

- [ ] **Step 4: Run to verify they pass**, plus `cargo test -p scenery-cli --test inventory_footprint --test local_footprint --test status_footprint`. Expected: all PASS.

- [ ] **Step 5: Commit**
```bash
git add crates/scenery-daemon/src/market/ crates/scenery-cli/src/market*.rs crates/scenery-cli/src/main.rs crates/scenery-cli/tests/market_footprint.rs
git commit -m "market: link repos, list, refresh and remove (scenery market)"
```

---

### Task 4: Install, update and uninstall a skill

**Files:**
- Create: `crates/scenery-daemon/src/managed_paths/local/market_install.rs`, `local/market_install_tests.rs`
- Modify: `local/mod.rs` (module, pub fns, test module), `local/record.rs` (`PendingInfo.market`, `market_of`, `named_in` includes update backups), `local/handover.rs` (skip market rows), `local/handover_tests.rs`
- Modify: `crates/scenery-cli/src/market.rs`, `market_tests.rs`, `crates/scenery-daemon/src/market/store.rs` (feed installs to `overlay_states`)

**Interfaces:**
- Consumes: Tasks 1–3; free mode's `try_lock_commands`, `recover_interrupted`, `recover_pending_locked`, `persist`/`PendingInfo`, `stash_removed_row` (make it `pub(super)`), the conversion swap used by `manage::build_and_swap`, `write_marker_row`, `link_claude_code`, `RestoreJournal` backups tagged `detail.origin = "local_managed"`.
- Produces:
  ```rust
  // local/record.rs
  #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
  pub struct MarketProvenance {
      pub origin: String,            // always "local_market"
      pub item_id: String, pub repo: String, pub commit: String,
      pub content_hash: String,      // tree hash of what was installed (sidecar excluded)
      pub accepted_findings: bool, pub installed_at: String,
      #[serde(default)] pub update_backups: Vec<String>,  // backups taken by updates; named for restore's purge
  }
  // PendingInfo gains: #[serde(default, skip_serializing_if = "Option::is_none")] pub(super) market: Option<MarketProvenance>
  pub(super) fn market_of(row: &LocalItem) -> Option<MarketProvenance>; // walks op record -> manage_record -> PendingInfo, like named_in

  // local/mod.rs (pub)
  pub struct MarketInstallRequest<'a> { pub item_id: &'a str, pub repo: &'a str, pub commit: &'a str, pub install_name: &'a str,
                                        pub staged_from: &'a Path /* the item's folder inside the snapshot */, pub expected_hash: &'a str, pub accept_findings: bool }
  pub struct MarketInstall { pub inventory_id: String, pub slug: String, pub state: String, pub provenance: MarketProvenance }
  // results use crate::market::{MarketResult, MarketOutcome} from Task 3; `id` is the item id
  pub fn install_market_skill(state: &AppState, home: &Path, req: &MarketInstallRequest) -> MarketResult;
  pub fn update_market_skill(state: &AppState, home: &Path, req: &MarketInstallRequest) -> MarketResult;
  pub fn uninstall_market_skill(state: &AppState, home: &Path, item_id: &str) -> MarketResult;
  pub fn market_installs(conn: &rusqlite::Connection) -> Vec<MarketInstall>; // read-only; rows in state managed or disabled carrying `market`
  ```
  `market list` opens `state.db` with `open_read_only_no_new_files` (only when it exists) to call `market_installs`. Install order: lock; recover; refuse `name_taken` when `~/.agents/skills/<name>` or `~/.claude/skills/<name>` exists (any type) or a `local_items` row for `skill:shared:<name>` exists in a state other than `removed`; `stash_removed_row`; copy `staged_from` into a staging dir beside the canonical path; hash the staged copy (≠ `expected_hash` → `changed`, "The downloaded copy no longer matches the catalog. Refresh the repository."); `check_tree` the staged copy (findings and not `accept_findings` → `has_findings`, nothing left behind); write the `pending` row (`canonical_existed: false`, `canonical_touched: true`, `market: Some(…)`); swap in; sidecar; `local_managed` marker row; Claude Code link; row → `managed` with `managed_record(empty, empty)` + `market`. `inventory_id` = `skill:shared:<name>`; `content_hash` = the staged hash (equal to what `scenery inventory` reports).
  Update: the row must carry `market` with this `item_id` and be `managed` (`disabled` → `not_supported` "Turn it on first, then update."; none → `not_found`); same hash as installed → `up_to_date`; findings rule as install; back up the current tree (journal entry `origin: local_managed`, `market_item: <id>`) and push the backup onto `update_backups`; swap; refresh provenance (`commit`, `content_hash`, `accepted_findings`, `installed_at`). Message names the backup when the old tree's hash differed from the recorded one ("Your edits are kept in <~-masked backup>.").
  Uninstall: `remove_skill(state, home, "skill:shared:<name>")` after checking the row's `market.item_id`; `removed` → `uninstalled`. `scenery local remove skill:shared:<name>` keeps working unchanged.
  Handover: `prepare`'s candidate filter also requires `market_of(row).is_none()`.
  CLI: `install`/`update` look the id up in `load_sources`; unknown → `not_found`; a plugin id → `not_supported` "Installing a whole plugin comes later. Install its skills one by one."; a skill whose overlaid state is `not_supported`/`name_taken` answers that state; then calls the function with `staged_from = snapshot_dir(...)/<path>`. State is opened lazily (`AppState::bootstrap_in`) only when an install or update will run, like `LazyState` in `local.rs`.

- [ ] **Step 1: Write the failing tests**

`market_install_tests.rs` (temp `HOME`, `AppState::bootstrap_in`, snapshot folders written directly):
```rust
#[test] fn install_writes_managed_layout() { /* ~/.agents/skills/notes real dir + sidecar; ~/.claude/skills/notes symlink to it; marker row origin local_managed; local_items skill:shared:notes state managed with market.item_id; outcome Installed */ }
#[test] fn installed_hash_matches_inventory() { /* content_hash == inventory::collect(...) item skill:shared:notes content_hash */ }
#[test] fn existing_user_skill_is_left_alone() { /* ~/.claude/skills/notes user dir -> NameTaken, tree bytes unchanged, no row */ }
#[test] fn second_item_with_same_name_is_name_taken() {}
#[test] fn findings_without_accept_install_nothing() { /* SKILL.md with `curl … | sh` -> HasFindings, findings non-empty, no file under ~/.agents/skills, no row */ }
#[test] fn findings_with_accept_install_and_record_it() { /* accepted_findings true */ }
#[test] fn changed_snapshot_is_refused() { /* expected_hash mismatch -> Changed */ }
#[test] fn crash_after_pending_row_is_rolled_back_by_recover_pending() { /* Stage hook after the pending row: recover_pending removes the canonical dir, the row and nothing else */ }
#[test] fn update_replaces_tree_and_keeps_backup() { /* Updated; update_backups len 1; backup content == old tree */ }
#[test] fn update_same_hash_is_up_to_date() {}
#[test] fn update_of_disabled_skill_is_not_supported() {}
#[test] fn update_of_edited_skill_names_the_backup() {}
#[test] fn uninstall_removes_and_keeps_backup() { /* Uninstalled; row removed; journal entry origin local_managed */ }
#[test] fn reinstall_after_uninstall_stashes_removed_row() {}
#[test] fn disable_enable_and_local_remove_work_on_market_skill() { /* disable_skill / enable_skill / remove_skill succeed; market_of(row) survives each */ }
#[test] fn paid_paths_treat_it_as_free_mode() { /* marker::free_mode_owns_slug(conn, "notes") and is_local_managed_path true */ }
```
`handover_tests.rs`: `handover_skips_market_installed_skill` (a signed-in tick registers nothing for it; row stays `managed`).
`market_tests.rs` (CLI, fake fetcher + snapshot):
```rust
#[test] fn install_json_reports_inventory_id_and_hash() { /* exit 0; results[0].inventory_id "skill:shared:proofread"; sources item state "installed" */ }
#[test] fn install_with_findings_exits_3_then_accept_exits_0() {}
#[test] fn install_plugin_id_is_not_supported() {}
#[test] fn install_uses_pinned_snapshot_without_network() { /* fetcher.pins == 1 (from add); install makes no fetcher call even though the fake now serves a new commit */ }
#[test] fn refresh_after_upstream_change_shows_update_available() {}
#[test] fn remove_source_keeps_installed_skill() { /* market remove o/r; ~/.agents/skills/proofread still there; inventory lists it */ }
```

- [ ] **Step 2: Run to verify they fail**
Run: `cargo test -p scenery-daemon market_install handover_skips_market && cargo test -p scenery-cli market`
Expected: FAIL to compile.

- [ ] **Step 3: Implement** the signatures above.

- [ ] **Step 4: Run to verify they pass**, plus `cargo test -p scenery-daemon managed_paths::local` (existing free-mode suites unchanged) and `cargo test -p scenery-cli --test local_footprint`. Expected: PASS.

- [ ] **Step 5: Commit**
```bash
git add crates/scenery-daemon/src/managed_paths/local/ crates/scenery-daemon/src/market/store.rs crates/scenery-cli/src/market*.rs
git commit -m "market: install, update and uninstall single skills as free-mode managed skills"
```

---

### Task 5: Restore, inventory `source`, uninstall routing, app contract fixtures

**Files:**
- Modify: `crates/scenery-daemon/src/managed_paths/local/restore.rs`, `local/restore_tests.rs`
- Modify: `crates/scenery-cli/src/uninstall_free.rs` (`has_free_items`, `restore_free_mode`), `crates/scenery-cli/src/local.rs` (`restore_inner` for `RunnerPresence::None`), `crates/scenery-cli/src/uninstall_free_tests.rs`, `local_tests.rs`
- Modify: `crates/scenery-daemon/src/managed_paths/inventory.rs`, `inventory_tests.rs`
- Modify: `crates/scenery-cli/tests/app_contract.rs`; Create: `apps/macos/Fixtures/runner/market-*.json`, `inventory-market.json`, `local-restore-market.json`; Modify: `apps/macos/Fixtures/runner/manifest.json` (regenerated)
- Modify: runner `CLAUDE.md` (new "Repo marketplace (free mode, phase 1)" section: commands, JSON, exit codes, storage, test origin, restore rules)

**Interfaces:**
- Consumes: Task 4's `market_of`, `MarketProvenance`, `market_installs`; Task 3's `market_dir`.
- Produces:
  - Restore: in `restore_all_with`, a row with `market_of(row).is_some()` never goes through `restore_skill`/`restore_stashed`. `managed`/`disabled`: unlink the Claude Code link (only a symlink to the canonical path); if the current tree's hash equals `provenance.content_hash` delete it, else move it to `~/Scenery-restored/<slug>[-N]` (added to `set_aside`); delete the `local_managed` marker row; delete the row. Result `removed`, message "Installed from <repo>; removed." (or "…; your edited copy is at <path>." with `restored`). `removed` rows and stashed `removed_skill` rows with `market` are deleted (result `removed`). Their backups are named by the row (`named_in` + `update_backups`), so the existing purge deletes them.
  - `restore_free_mode`: after every item restored, delete `market_dir(root)` before the purge decision; `has_free_items` also returns true when `market/` is non-empty. `scenery local restore` with `presence == none` deletes `<root>/market` (then `<root>` if empty) and adds one result `{"id": "market", "result": "removed", "message": "Linked repositories forgotten."}`; with no `market/` it is unchanged ("nothing to restore", nothing created).
  - Inventory: `InventoryItem` gains `#[serde(skip_serializing_if = "Option::is_none")] pub source: Option<InventorySource>`, filled for `client == "shared"` skill items (managed and turned off) whose `local_items` row carries `market`: `{"origin": "local_market", "repo": "owner/repo", "commit": "<40 hex>", "item_id": "market:…"}`. Schema stays 1; existing fixtures stay byte-identical.
  - Contract fixtures (new home `market_home`, `Recorder` gains an optional `SCENERY_MARKET_TEST_ORIGIN` env for market runs; `normalize` maps `fetched_at` to the fixed `SCANNED_AT`). Mock repo `scenery-fixtures/market-demo` at commit `0123456789abcdef0123456789abcdef01234567` (then `89abcdef0123456789abcdef0123456789abcdef` for the refresh): `.claude-plugin/marketplace.json` with plugin `writing` (source `./plugins/writing`, one command, skill `proofread`) and an external `{"source":"github","repo":"someone/elsewhere"}` plugin; `skills/fetcher` (a `curl … | sh` line → finding); `skills/notes` (clashes with a user skill `~/.claude/skills/notes` in the home). Recorded in this order:

| file | argv | exit |
|---|---|---|
| `market-list-empty.json` | `market list --json` | 0 |
| `market-add.json` | `market add scenery-fixtures/market-demo --json` | 0 |
| `market-add-not-found.json` | `market add scenery-fixtures/missing --json` (404) | 1 |
| `market-install.json` | `market install market:scenery-fixtures/market-demo:skill:plugins/writing/skills/proofread --json` | 0 |
| `market-install-findings.json` | `market install market:…:skill:skills/fetcher --json` | 3 |
| `market-install-accepted.json` | same + `--accept-findings` | 0 |
| `market-install-name-taken.json` | `market install market:…:skill:skills/notes --json` | 3 |
| `inventory-market.json` | `inventory --json` | 0 |
| `market-refresh.json` | `market refresh scenery-fixtures/market-demo --json` (new commit, proofread changed) | 0 |
| `market-update.json` | `market update market:…:skill:plugins/writing/skills/proofread --json` | 0 |
| `market-uninstall.json` | `market uninstall market:…:skill:skills/fetcher --json` | 0 |
| `market-remove.json` | `market remove scenery-fixtures/market-demo --json` | 0 |
| `local-restore-market.json` | `local restore --json` | 0 |
| `market-refused.json` | `market list --json` in the signed-in full-runner home | 2 |

- [ ] **Step 1: Write the failing tests**

`restore_tests.rs`:
```rust
#[test] fn restore_deletes_unedited_market_skill() { /* ~/.agents/skills/x and ~/.claude/skills/x gone; result removed; no ~/Scenery-restored */ }
#[test] fn restore_sets_aside_edited_market_skill() { /* edited file kept at ~/Scenery-restored/x; set_aside lists it */ }
#[test] fn restore_drops_removed_market_rows_and_their_backups() {}
#[test] fn restore_mixes_market_and_managed_skills() { /* a local-managed skill goes back to its original path in the same run */ }
```
`uninstall_free_tests.rs`: `restore_free_mode_deletes_market_dir`, `market_dir_alone_counts_as_free_items`.
`local_tests.rs`: `restore_with_presence_none_forgets_linked_repos` (only `market/` existed → removed, root removed, result id `market`), `restore_with_nothing_still_creates_nothing`.
`inventory_tests.rs`: `market_skill_has_source`, `other_items_have_no_source_key` (serialized JSON has no `"source"` key).
`app_contract.rs`: extend `app_fixtures_match_the_runner` with the table above, asserting per step: `result_of(v, id)` equals `added`, `repo_not_found`, `installed`, `has_findings` (with non-empty `findings[*].remediation`), `installed`, `name_taken`; `item(inv, "skill:shared:proofread")["source"]["repo"] == "scenery-fixtures/market-demo"`; after refresh the proofread item's `state == "update_available"`; restore leaves no `<data>/market`.

- [ ] **Step 2: Run to verify they fail**
Run: `cargo test -p scenery-daemon restore_ market_skill_has_source && cargo test -p scenery-cli restore_ market_dir && cargo test -p scenery-cli --test app_contract`
Expected: FAIL.

- [ ] **Step 3: Implement** the Produces list; regenerate fixtures with `SCENERY_UPDATE_APP_FIXTURES=1 cargo test -p scenery-cli --test app_contract`, review the diff (existing fixtures must be unchanged), update `CLAUDE.md`.

- [ ] **Step 4: Run to verify they pass**
Run: `cargo test --workspace && cargo clippy --all-targets -- -D warnings && cargo fmt --check`
Expected: PASS.

- [ ] **Step 5: Commit**
```bash
git add crates/ apps/macos/Fixtures/runner/ CLAUDE.md
git commit -m "market: restore removes market installs and linked repos, inventory source, app fixtures"
```

---

### Task 6: App model: market client, cache, actions, accepted findings

**Files:**
- Create: `apps/macos/Sources/SceneryKit/Models/MarketReport.swift`, `Runner/MarketClient.swift`, `Store/MarketStore.swift`, `Market/CatalogPresentation.swift`, `App/AppModel+Market.swift`
- Modify: `Runner/ProcessRunnerClient.swift`, `Runner/LiveRunner.swift`, `Models/Inventory.swift` (`source`), `App/AppModel.swift`, `App/PresentationCoordinator.swift`, `Results/DetailPresentation.swift`, `Copy.swift`, `Sources/SceneryApp/SceneryApp.swift` (wiring)
- Test: `apps/macos/Tests/SceneryKitTests/MarketDecodingTests.swift`, `MarketClientTests.swift`, `MarketModelTests.swift`, `Support/FakeMarketClient.swift`

**Interfaces:**
- Consumes: Task 5's fixtures (`market-*.json`, `inventory-market.json`) via `Fixtures`.
- Produces:
  ```swift
  public struct MarketReport: Codable, Equatable { schema: Int; command: String; presence: Presence; sources: [MarketSource]; results: [MarketResult] }
  public struct MarketSource: Codable, Equatable, Identifiable { id, url, commit, fetchedAt: String; truncated: Bool; skillsFound, pluginsFound: Int; warnings: [String]; items: [CatalogItem] }
  public struct CatalogItem: Codable, Equatable, Identifiable { id, kind, name: String; description: String?; path: String; installName: String?; plugins: [String];
      contentHash: String?; check: CheckResult; state: CatalogState; reason: String?; sourceKind: String?; external: ExternalSource?;
      contents: PluginContents?; skills: [String]; mcpServers: [String]; installed: InstalledInfo? }
  public enum CatalogState: String, Codable { case available, installed, updateAvailable = "update_available", nameTaken = "name_taken",
      notSupported = "not_supported", contentsOnly = "contents_only", unknown }   // decodeOrUnknown, like ItemState
  public struct ExternalSource: Codable, Equatable { repo, url, path, sha: String? }
  public struct PluginContents: Codable, Equatable { commands, agents, skills, hooks, mcpServers: Int }
  public struct InstalledInfo: Codable, Equatable { inventoryId, commit, contentHash: String; acceptedFindings: Bool; state: String }
  public struct MarketResult: Codable, Equatable { id, result: MarketOutcome, message: String; inventoryId: String?; contentHash: String?; findings: [Finding] }
  public enum MarketOutcome: String, Codable { added, refreshed, upToDate = "up_to_date", removed, installed, updated, uninstalled, hasFindings = "has_findings",
      nameTaken = "name_taken", changed, notSupported = "not_supported", notFound = "not_found", repoNotFound = "repo_not_found", rateLimited = "rate_limited", refused, failed, unknown }
  public struct InventorySource: Codable, Equatable { origin, repo, commit, itemId: String }   // InventoryItem.source: InventorySource?
  public struct MarketCommandResult: Equatable { report: MarketReport; exitCode: Int32 }

  public protocol MarketClient: Sendable {
      func marketList() async throws -> MarketCommandResult
      func marketAdd(_ input: String) async throws -> MarketCommandResult
      func marketRefresh(_ sourceID: String) async throws -> MarketCommandResult
      func marketRemove(_ sourceID: String) async throws -> MarketCommandResult
      func marketInstall(_ itemIDs: [String], acceptFindings: Bool) async throws -> MarketCommandResult
      func marketUpdate(_ itemIDs: [String], acceptFindings: Bool) async throws -> MarketCommandResult
      func marketUninstall(_ itemIDs: [String]) async throws -> MarketCommandResult
  }
  // ProcessRunnerClient: MarketClient — argv ["market", <cmd>, …, "--json"]; "--accept-findings" before "--json" when true;
  //   timeouts: list/remove/install/update/uninstall 300 s (localTimeout), add/refresh 600 s (static let marketFetchTimeout);
  //   exit 0–3 with a report; exit 2 with blank stdout -> RunnerError.usage. MissingHelperRunner: MarketClient throws .helperMissing.
  public final class MarketStore { init(folder: AppFolder); func load() -> MarketReport?; func save(_ r: MarketReport) throws; func delete() throws } // "market-list.json"

  // CatalogPresentation.swift
  public enum CatalogButton: Equatable { case install, installed, update, notSupported, nameTaken, none }  // plugins: .none
  public struct CatalogRow: Equatable, Identifiable { id, name, kindLabel: String; description: String?; button: CatalogButton; failing: Bool; worst: Severity?; selectable: Bool /* install or update */ }
  public struct CatalogDetail: Equatable { item: CatalogItem; repoLine: String /* "owner/repo at 0123456" */; installsTo: String; findings: [DetailFinding];
      contents: [LabelledCount] /* plugins: Commands, Agents, Skills, Hooks, MCP servers; empty for skills */; memberSkills: [CatalogRow]; mcpServers: [String]; note: String? /* reason text, update hint */ }
  public struct LabelledCount: Equatable { label: String; count: Int }
  public enum CatalogPresenter { static func rows(_ s: MarketSource) -> [CatalogRow]; static func detail(_ id: String, in s: MarketSource) -> CatalogDetail? }
  ```
  Catalog rows: plugins first then skills, each by name; a skill inside a plugin is listed both in the table and on its plugin's page. `DetailFinding` is built by the same function `DetailPresentation.swift` uses for installed items (made internal, not copied), so remediation and fallbacks match the installed detail page.
- AppModel (stored in `AppModel.swift`, logic in `AppModel+Market.swift`):
  ```swift
  // init gains: market: MarketClient? = nil, marketStore: MarketStore? = nil
  @Published public private(set) var marketReport: MarketReport?      // loaded from MarketStore in start(); never a runner call at launch
  @Published public private(set) var marketSourceID: String?           // non-nil: the catalog of that source is the screen
  @Published public private(set) var catalogDetailItemID: String?
  @Published public private(set) var marketSelection: Set<String> = []
  @Published public private(set) var addRepositoryProgress: String?    // non-nil while add runs
  @Published public private(set) var addRepositoryError: String?
  public var marketplaceVisible: Bool { market != nil && managementAllowed && resultsShowing }
  func showRepository(_ id: String); func showCatalogDetail(_ id: String)   // closeDetail() also clears catalogDetailItemID
  func requestAddRepository(); func addRepository(_ input: String) async; func refreshRepository(_ id: String) async
  func requestRemoveRepository(_ id: String); func confirmRemoveRepository() async
  func install(_ ids: [String]) async; func update(_ ids: [String]) async; func confirmInstallAnyway() async; func cancelInstallAnyway()
  func uninstall(_ ids: [String]) async
  var canAddRepository: Bool; var canRefreshRepository: Bool            // menu/toolbar gating, like canScanAgain
  func rememberAccepted(_ id: String, hash: String)                     // in AppModel.swift: sets acceptedFailing and saves app-state.json
  ```
  Presentation gains `.addRepository`, `.installFindings([CatalogItem])`, `.removeRepositoryConfirm(String)` (and `Kind` cases). Flow: `install` runs `marketInstall(ids, acceptFindings: false)`; results `has_findings` → present `.installFindings(items)`; `confirmInstallAnyway` runs `marketInstall(thoseIDs, acceptFindings: true)` (or `marketUpdate` for an update) and for every `installed`/`updated` result calls `rememberAccepted(inventoryId, contentHash)`; every market command saves its report to `MarketStore` and sets `marketReport`; install/update/uninstall then run one `runner.inventory()` (not `adoptAll`). `adoptAll()` ends with one `marketList()` when `marketplaceVisible`. `restore()` with no failures deletes `MarketStore` and clears the market state. Results `name_taken`, `changed`, `not_supported`, `repo_not_found`, `rate_limited`, `failed` show their runner message as `actionMessage` (add: as `addRepositoryError` inside the sheet, sheet stays open). Busy rule: every market action is ignored while `isBusy`.
  Installed table: `DetailPresentation` gains `sourceLine: String?` ("Installed from owner/repo (0123456)") from `InventoryItem.source`.
- Copy keys (exact text): `sidebarMarketplace` "Marketplace", `addRepository` "Add Repository…", `addRepositoryTitle` "Add a repository", `addRepositoryHint` "Only public GitHub repositories work in the free version.", `addRepositoryPlaceholder` "github.com/owner/repo or owner/repo", `addRepositoryButton` "Add", `addRepositoryProgress` "Downloading %@…", `refreshRepository` "Refresh Repository", `removeRepository` "Remove Repository", `removeRepositoryTitle` "Remove %@?", `removeRepositoryBody` "Scenery forgets this repository and its downloaded copy. Skills you installed from it stay installed.", `catalogInstall` "Install", `catalogInstalled` "Installed", `catalogUpdate` "Update", `catalogNotSupported` "Not supported", `catalogNameTaken` "Name in use", `catalogInstallMany` "Install (%d)", `catalogKindSkill` "Skill", `catalogKindPlugin` "Plugin", `catalogRepoLine` "%@ at %@", `catalogFetchedAt` "Downloaded %@", `catalogInstallsToSkill` "Every client: the shared skills folder, linked for Claude Code.", `catalogPluginLater` "Installing a whole plugin comes later. Install its skills one by one.", `catalogContains` "Contains", `catalogMcpListed` "MCP servers in this plugin", `catalogUpdateHint` "New versions show after Refresh Repository.", `catalogTruncated` "This repository lists more than Scenery shows (%d skills found).", `catalogReasonInvalidName` "Its folder name cannot be used as a skill name.", `catalogReasonSymlink` "It contains a link to another file, which Scenery does not install.", `catalogReasonExternal` "It lives in another repository.", `catalogReasonUnsupported` "Its source type is not supported.", `catalogReasonMissing` "Its folder is missing from the repository.", `catalogNameTakenNote` "A skill with this name is already on this Mac. Scenery leaves it as it is.", `catalogUninstall` "Uninstall", `installFindingsTitleOne` "%@ has check findings", `installFindingsTitleMany` "%d skills have check findings", `installFindingsBody` "The basic check found what is listed below. A basic check can miss things, and a finding is not proof of harm. You decide.", `installAnyway` "Install anyway", `detailInstalledFrom` "Installed from %@ (%@)", `catalogEmpty` "This repository has no skills or plugins Scenery can list.".

- [ ] **Step 1: Write the failing tests**
```swift
struct MarketDecodingTests {
    @Test func every_market_fixture_decodes() async throws { /* each manifest entry whose file starts with "market-" decodes to MarketReport, schema 1 */ }
    @Test func inventory_market_has_source() async throws { /* skill:shared:proofread source.repo == "scenery-fixtures/market-demo" */ }
    @Test func unknown_state_and_outcome_decode_as_unknown() async throws {}
}
struct MarketClientTests {
    @Test func install_argv_with_accept() async throws { /* ["market","install","a","b","--accept-findings","--json"], timeout 300 */ }
    @Test func add_uses_fetch_timeout() async throws { /* ["market","add","owner/repo","--json"], timeout 600 */ }
    @Test func exit_codes_0_to_3_carry_reports() async throws { /* fixtures market-install-findings (3), market-add-not-found (1), market-refused (2) */ }
    @Test func exit_2_blank_stdout_is_usage() async throws {}
}
struct MarketModelTests {
    @Test func launch_runs_no_market_command_and_loads_cache() async throws { /* FakeMarketClient.calls empty after start(); marketReport == cached */ }
    @Test func marketplace_hidden_with_full_runner() async throws {}
    @Test func marketplace_hidden_without_market_client() async throws {}
    @Test func add_saves_report_and_shows_source() async throws {}
    @Test func add_error_stays_in_sheet() async throws { /* repo_not_found -> addRepositoryError == runner message, presentation still .addRepository */ }
    @Test func install_with_findings_asks_then_installs_with_accept() async throws {}
    @Test func accepted_install_is_not_turned_off_by_refresh() async throws { /* after confirmInstallAnyway, adoptAll with a scan where skill:shared:fetcher is managed + failing runs no disable */ }
    @Test func cancel_install_anyway_installs_nothing() async throws {}
    @Test func name_taken_shows_message() async throws {}
    @Test func refresh_runs_market_list_after_adoption() async throws {}
    @Test func restore_forgets_market_cache() async throws {}
    @Test func second_action_while_busy_is_ignored() async throws {}
    @Test func catalog_rows_plugins_first_and_buttons() async throws { /* from market-add.json: writing plugin .none, proofread .install, notes .nameTaken, fetcher failing */ }
    @Test func catalog_detail_of_plugin_lists_member_skills_and_mcp_first() async throws {}
}
```
Add each new `CopyKey` to the existing `CopyTests` checks (no "safe"/"clean", no empty string).

- [ ] **Step 2: Run to verify they fail**
Run: `cd apps/macos && scripts/test.sh --filter Market`
Expected: FAIL to build.

- [ ] **Step 3: Implement** the Produces list and wire `SceneryApp.swift` (`LiveRunner.makeMarket(bundleURL:environment:registry:) -> MarketClient`, `MarketStore(folder: appFolder)`).

- [ ] **Step 4: Run to verify they pass**
Run: `cd apps/macos && scripts/test.sh`
Expected: PASS (all suites, not only Market).

- [ ] **Step 5: Commit**
```bash
git add apps/macos/Sources/SceneryKit apps/macos/Sources/SceneryApp/SceneryApp.swift apps/macos/Tests
git commit -m "app: market client, cached catalog, install with findings confirm"
```

---

### Task 7: App views: Marketplace sidebar, Add repository, catalog table and detail, menus, snapshots

**Files:**
- Create: `apps/macos/Sources/SceneryApp/Views/Market/CatalogView.swift`, `Market/CatalogRowView.swift`, `Market/CatalogDetailView.swift`, `Market/AddRepositorySheet.swift`, `Market/InstallFindingsSheet.swift`
- Modify: `Views/SidebarView.swift`, `Views/RootView.swift` (or `ResultsView.swift`: the catalog replaces the results table while `marketSourceID != nil`), `Views/PresentationHost.swift`, `Views/ItemDetailView.swift` (`sourceLine`), `Shell/WindowShell.swift` (Back also closes the catalog detail), `MainMenu.swift`, `SceneryApp.swift` (`AppDelegate.addRepository`, `refreshRepository` selectors + validation), `Snapshot/SnapshotRenderer.swift`

**Interfaces:**
- Consumes: Task 6's model API, `CatalogPresenter`, Copy keys.
- Produces (views only; no logic beyond binding):
  - Sidebar: the existing category `List` gets a second `Section(Copy.text(.sidebarMarketplace))`, shown when `model.marketplaceVisible`: one row per `marketReport.sources` (symbol `shippingbox`, label `owner/repo`, count = catalog rows), then a non-selectable "Add Repository…" row (symbol `plus`) that calls `requestAddRepository()`. The `List` selection binds to `enum SidebarItem: Hashable { case category(SidebarCategory), repository(String) }` (in `SidebarView.swift`): `.repository(id)` → `showRepository(id)`, `.category(c)` → clears `marketSourceID` and sets `sidebarSelection`. Source rows have a context menu: Refresh Repository, Remove Repository.
  - `CatalogView`: title row (`owner/repo`, `catalogRepoLine` commit short 7, `catalogFetchedAt`, buttons Refresh Repository / Remove Repository with `ScnButtonStyle(.secondary, size: .sm)`), `catalogTruncated` notice when `truncated`, then the table in the results table's style: `[TriStateCheckbox] Name · State`, name cell = kind chip (`ChipView`) + name + `FailIcon` when failing + one muted line of description; state cell = `catalogInstall`/`catalogUpdate` button, or a muted label for Installed / Not supported / Name in use, nothing for plugins. Ticking rows shows the bulk bar with `catalogInstallMany`. Row click opens `CatalogDetailView`. Empty catalog → `EmptyStateCard` with `catalogEmpty`.
  - `CatalogDetailView` (same layout as `ItemDetailView`; toolbar Back and Escape return): name + kind chip, description, `repoLine`, Where it installs (`catalogInstallsToSkill` or `catalogPluginLater`), state button (Install / Update / Uninstall for installed), for plugins: MCP servers first (`catalogMcpListed`), `catalogContains` counts, then member skills as rows with their own buttons; findings with "How to fix" reusing `findingView`; `note` (reason text, `catalogNameTakenNote`, `catalogUpdateHint` on installed items).
  - `AddRepositorySheet` (`scnSheet()`, `ScnTextFieldStyle`): `addRepositoryTitle`, field with `addRepositoryPlaceholder`, `addRepositoryHint`, inline `addRepositoryError` (`.scnNotice(tone: .red)`), progress line `addRepositoryProgress` with a small `ProgressView` while running, buttons Cancel / Add (Add disabled on blank input or while running; Return submits).
  - `InstallFindingsSheet`: `installFindingsTitleOne/Many`, `installFindingsBody`, per item its findings (what, rule `file:line`, how to fix), buttons Cancel (default) / Install anyway.
  - Remove confirm uses the existing `ConfirmationSheet` via `model.confirmation(for: .removeRepositoryConfirm(id))` (destructive button `removeRepository`).
  - View menu: after Refresh, `Add Repository…` (⇧⌘N, `canAddRepository`) and `Refresh Repository` (⇧⌘R, `canRefreshRepository`); Back (⌘[) also works on the catalog detail page (`canGoBack` covers it).
  - Snapshot scenarios (names fixed): `results-sidebar-marketplace`, `market-catalog`, `market-catalog-selected`, `market-catalog-truncated`, `market-detail-skill-flagged`, `market-detail-plugin`, `market-detail-installed-update`, `detail-installed-from-market`, `sheet-add-repository`, `sheet-add-repository-progress`, `sheet-add-repository-error`, `sheet-install-findings` (fit), `sheet-confirm-remove-repository` (fit), built from `market-add.json`, `market-refresh.json`, `market-install-findings.json` and `inventory-market.json` via a `FixtureMarket: MarketClient`.

- [ ] **Step 1: Write the failing test**: in `SidebarFilterTests`/`SelectionDetailTests`, add `@Test func back_closes_catalog_detail()` (`showCatalogDetail` then `closeDetail()` → `catalogDetailItemID == nil`, `canGoBack` false) and `@Test func picking_a_category_leaves_the_marketplace()`; register the snapshot scenario names in `SnapshotRenderer` so `scripts/snapshots.sh` fails on a missing view.

- [ ] **Step 2: Run to verify it fails**
Run: `cd apps/macos && scripts/test.sh --filter SidebarFilterTests && swift build`
Expected: FAIL (views/scenarios missing).

- [ ] **Step 3: Implement** the views and wiring above.

- [ ] **Step 4: Verify**
Run: `cd apps/macos && scripts/test.sh && scripts/snapshots.sh "$TMPDIR/scn-snaps" && scripts/test_build_app.sh`
Expected: tests PASS; every scenario above renders light and dark at both sizes with no "skipped" line; review the PNGs (no clipped text at minimum size, chips never green, the warning icon on fetcher).

- [ ] **Step 5: Commit**
```bash
git add apps/macos/Sources apps/macos/Tests
git commit -m "app: Marketplace sidebar, add repository, catalog table and detail"
```

---

### Controller step (not an implementer task): VM test on the stock Mac

Run by the controller after Task 7, on `ssh scenerytest` (macOS 26 VM, stock: no git, gh, minisign, brew or Xcode). POSIX `sh` only; the app is built on the dev Mac with `apps/macos/scripts/build-app.sh` and copied through the shared folder `~/code/scenerytests`.

1. `scripts/smoke-app-vm.sh <dmg>` passes (install, `inventory --json`, launch, kill, nothing written).
2. With `H="$HOME/Applications/Scenery.app/Contents/MacOS/scenery"` and `SCENERY_MARKET_TEST_ORIGIN=http://127.0.0.1:9` exported (proves the release build ignores it):
   - `"$H" market add anthropics/skills --json` → exit 0; two plugins (`document-skills`, `example-skills`, `contents_only`), 17+ skills, each skill's `plugins` names exactly one of them.
   - `"$H" market add https://github.com/vercel-labs/agent-skills --json` → exit 0 (its root `CLAUDE.md` symlink is skipped), 9 skills `available`, no plugin.
   - `"$H" market add K-Dense-AI/scientific-agent-skills --json` → exit 1, too-large message, `market list` unchanged.
   - `"$H" market add anthropics/does-not-exist-xyz --json` → exit 1, `repo_not_found`.
   - Install one skill from each repo; `inventory --json` lists both as `skill:shared:<name>` with `source`; `ls -l ~/.claude/skills/<name>` is a link into `~/.agents/skills`.
   - `"$H" local disable` / `enable` one of them, `"$H" market uninstall` the other, then `"$H" local restore --json` → both gone, `~/Library/Application Support/Scenery` gone (or holds only kept data, `data_kept` says so), no `~/Scenery-restored`.
3. In the app (screen sharing): Get started; Add Repository… with `/plugin marketplace add anthropics/skills`; catalog shows; Install a skill with findings (if none, any skill) → sheet or install; Refresh (⌘R) leaves it on; Restore original setup → Welcome, Marketplace gone after the next Get started.
4. Record the runner version, both repos' commits and the results in the board card; file a card for anything that failed.
