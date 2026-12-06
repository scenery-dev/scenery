# CLAUDE.md — scenery (runner)

This file provides guidance to Claude Code (claude.ai/code) when working in this repo.

## Task Tracking — read this to understand project state

**All tasks are tracked on the GitHub Project board, not in this file.** It is the single source of truth for what's planned, in flight, and done across every Scenery repo.

- **Board:** Scenery Roadmap → https://github.com/orgs/scenery-dev/projects/1 (org-level, private)
- **Status flow:** Backlog → Todo → In Progress → Blocked → Done
- **Component field:** `runner` · `backend` · `gateway` · `portal` · `harness` · `site` — runner work in this repo uses `runner`.

At the start of a session, list open tasks to orient yourself; when you pick up or finish work, move the card. Do not maintain ad-hoc TODO lists in code or docs — file a card instead.

```bash
# Runner tasks, current state
gh project item-list 1 --owner scenery-dev

# File a new task
gh project item-create 1 --owner scenery-dev --title "..." --body "..."

# Open the board
gh project view 1 --owner scenery-dev --web
```

## What this is

`scenery` is the **Scenery runner** — a per-user local Rust agent that delivers governed AI tools and skills to AI clients over MCP. The architecture (long-running daemon + thin per-client shim) is documented in:

- `../context/RUN1_DAEMON_PIVOT_DECISION.md`
- `../context/RUN1_DAEMON_SPEC.md`
- `../context/IMPLEMENTATION_PLAN_v3.md` (Phase RUN1)

## Naming

- Repo / workspace / crates: `scenery` (`scenery-{manifest,core,mcp,daemon,shim,cli}`).
- Public / marketing / user-facing docs: "the Scenery runner" or "the runner".
- Single shipped binary: `scenery` (from `scenery-cli`) — what users actually type. `scn` is a short alias: a symlink to `scenery` placed next to it by every install path (release tarball, `scripts/install.sh`, the Homebrew formula's `bin.install_symlink`). The binary resolves symlinks via `current_exe`, so `scn` behaves identically.
  - `scenery daemon run` starts the long-running daemon.
  - `scenery mcp serve` is the MCP relay/shim.

## Architecture (M0 target)

```
AI client  --stdio MCP JSON-RPC-->  scenery mcp serve  (shim, ~5 MB RSS)
                                              |
                                              | Unix socket / named pipe
                                              v
                                        scenery  (daemon, ~40 MB RSS idle)
                                              |
                                  ┌───────────┼────────────┐
                                  v           v            v
                        Backend MCP    Registry HTTPS    OAuth callback
                        (HTTP/2)       (audit, policy)   (fixed local port)
```

- **Daemon** owns: BackendRegistry (live backend MCP connections), SQLite, audit buffer, policy cache, registry sync, OAuth callbacks, credential broker client, future session budgets / kill switch.
- **Shim** owns: one stdio connection to AI client, one socket to daemon, JSON-RPC frame relay, in-process fallback if daemon unreachable >2s.

## Crate layout

```
crates/
├── scenery-manifest/   library — manifest types
├── scenery-core/       library — state, installer, registry, policy, executor
├── scenery-mcp/        library — MCP protocol, aggregator, Backend trait, client setup
├── scenery-daemon/     library — daemon entry point (scenery_daemon::run_daemon); reused by the CLI via `daemon run`
├── scenery-shim/       library — stdio↔socket relay entry point (scenery_shim::run_shim); reused by the CLI via `mcp serve`
└── scenery-cli/        binary — scenery (the only shipped binary; embeds daemon + shim via `daemon run` / `mcp serve`)
```

## Build & dev

```bash
cargo build
cargo build --release
cargo test
cargo test -p scenery-core
cargo clippy
cargo fmt
```

## Testing unreleased builds

`scripts/dev-push.sh [host] [--status|--revert]` builds the working tree on
spaceghost (remote cargo, no tag/signing/brew), installs it to
`~/.local/share/Scenery/dev-bin/`, and activates it via a second systemd
drop-in (`zz-dev-binary.conf`; `local.conf` untouched). Use `scenery-dev` for the
dev CLI. The override survives `brew services restart` until `--revert`. On macOS:
`brew services stop scenery`, `cargo build --release`, then run
`target/release/scenery daemon run --foreground`.

## Authoring with Scenery (2.4.0)

Local edits (Phase 9a, 2.5.0): `managed_paths/drift.rs` hashes a skill's WHOLE tree (`scenery_core::skill_tree`, marker `hash_version=2`; a v1 marker is re-baselined once if `SKILL.md` still matches, else it is an edit). `DriftStatus` for skills is `Clean | EditedOwn | EditedCatalog | Deleted` (MCP/plugins keep `Drifted`); authorship comes from the snapshot (`skill_local_state`, `managed_paths/local_edits.rs`), falling back to the auto-managed marker. `local_edits::upload_edit` sends the edited tree to `POST /runner/skills/{id}/versions/local` (own = private version, catalog = branch), debounced (an edit with a file modified in the last `SCENERY_LOCAL_EDIT_SETTLE_SECS`, default 30, waits for the next scan), holds a tree with a secret pattern, retries failures, then makes the tree the marker baseline and reports the branch state (`PATCH /api/installations/{id}`). Own skills always run, in every mode; catalog edits are branches in `audit_only`/`warn` and uploaded-then-quarantined in the strict modes.

Branches, merge and share (Phase 9b, 2.6.0): `managed_paths/skill_merge.rs` + `scenery skill merge|share|history|rollback` (`crates/scenery-cli/src/skill_edits.rs`). `scenery skill merge <slug>` fetches the server's three-way merge (`GET /runner/skills/{id}/merge-preview`) and writes it, conflict markers included, to `<data dir>/merges/<slug>/` (the running skill is untouched; binary / delete-modify conflicts keep MINE at the path and THEIRS as `<path>.theirs`). `--continue` refuses while a `<<<<<<<`/`>>>>>>>` line, a leftover `=======` in a conflicted file or a `.theirs` file remains, then uploads via `versions/local` with `base_version` = the catalog head; `--apply` (alone or with `--continue`) swaps the tree into the live skill after copying the old one to `merges/<slug>.pre-merge-<ts>/`, never over edits that were not uploaded. The portal's clean "Merge update" arrives as the `skill_merge` SSE event (download `local-versions/{id}/source`, same apply). In a strict mode (`quarantine`/`approve_required`) a branch never runs, so a merge is only saved under `merges/`. `scenery skill share <slug>` uploads unsynced edits and submits a catalog branch to IT (`POST /runner/skills/{id}/change-requests`, 409 `needs_rebase` means merge first); own/dev skills go through the existing Share flow. The reconciler also never installs a registry version over a local branch that holds unuploaded edits (e.g. right after a change request is approved). `scenery uninstall` and `scenery skill uninstall` copy unsynced catalog-branch edits to `~/Scenery-uninstall-<ts>/branches/<slug>/` (a synced branch needs no copy). Backend gate: the new endpoints answer 426 below runner 2.6.0.

Legacy removal (Phase 8, 2.6.0): the adopt flow is gone from the runner: no `discovery_adopted` / `discovery_publish_requested` SSE handlers, no `managed_paths/adopt_publish.rs` or `publish.rs`, no `RegistryClient::adopt_publish`, and the startup migrator (`ManagedPathsReconciler::migrate_existing`, `migrator.rs`) no longer touches skills or `~/.claude/skills` (the pre-pivot `migrate_skills_to_agents_dir` is deleted too): every skill goes through `discoveries.rs` + `auto_manage.rs`. `migrate_existing` still migrates plugins and `~/.claude.json` MCP entries (backend `/portal/managed-paths/migrate`); `migrator.rs` also keeps the backup `manifest.json` types `rollback.rs` reads. A tracked or auto-managed skill is never re-adopted across a restart (`mod_tests.rs`). The backend answers runners older than 2.3.0 with 426 on the `discoveries` route class.

MCP tools `scenery_create_skill`, `scenery_check_skill`, `scenery_share_skill` (exposed by default, as are `scenery_mcp_catalog` / `scenery_mcp_request` when signed in; the other management tools need `SCENERY_EXPOSE_BUILTIN_TOOLS=1`) live in `crates/scenery-mcp/src/authoring_tools.rs`; the daemon registers the create hook (`managed_paths/authoring.rs`: register, then the same transactional conversion as auto-manage). The built-in skill `authoring-with-scenery` is `crates/scenery-daemon/assets/authoring-with-scenery/SKILL.md`, written by `managed_paths/builtin.rs` at start (marker row `origin='builtin'`); discovery, auto-manage, drift, upload and Share skip it and `scenery uninstall` removes it. Share always submits with `force_review` (the confirm token goes to the AI, and the hand-rolled MCP server has no server-to-client request path for elicitation), so an AI-client share never publishes straight to the catalog. `path` arguments must resolve (canonicalized, symlinks followed) to a folder directly under `~/.agents/skills` or `~/.claude/skills`. Backend gate: the new endpoints answer 426 below runner 2.4.0.

## Runnerless scan (2.8.0)

`scenery scan --once` (`crates/scenery-cli/src/scan/`) inventories this machine's skills, MCP servers and plugins and uploads one report to the backend (`/scan/session`, `/scan/reports`) without installing or pairing anything. Auth is an org scan token (`SCENERY_SCAN_TOKEN` or `--token-file`, never argv) or `--login` (in-process browser sign-in, session revoked at exit, also on SIGINT/SIGTERM/SIGHUP). Exit 0 uploaded or runner present, 2 usage/config, 3 upload failed and the report was saved. Zero footprint is a contract: no `AppState::bootstrap`, no keychain, nothing under the Scenery data dir or AI-client config; the only file it writes is the report, on a failed upload or with `--out` (`tests/scan_footprint.rs` pins this). `scripts/scan.sh` is the one-liner (`curl -fsSL https://install.scenery.dev/scan.sh | sh`): it downloads the release into a temp dir, verifies it like `install.sh`, runs the scan and removes the temp dir; `SCENERY_SCAN_VERSION` pins a tag. Release stamping: `release.yml` runs `scripts/stamp-release-scripts.sh`, which fills the `# >>> scenery release stamp >>>` block of `scan.sh` and `install.sh` with the tag and every tarball's SHA-256, then `scan-mdm.sh` with the tag and the stamped `scan.sh`'s SHA-256; the stamped copies are the release assets in the signed `SHA256SUMS`. A stamped script running its own tag verifies with `shasum`/`sha256sum` alone (trust root: HTTPS to the install host) and adds the minisign / signed-in gh check when present; the unstamped repo copy (or another tag) requires minisign or gh, with no bypass. `sign-release.sh` and `release.sh` run `stamp-release-scripts.sh --check`. Tests: `scripts/test_stamp.sh`, `test_scan_sh.sh`, `test_scan_mdm.sh`, `test_install_sh.sh`. The backend's `deploy.sh` serves the stamped copies with `SCENERY_RUNNER_TAG=vX.Y.Z` (minisign-verified `gh release download`; without it, the unstamped repo copies), and each box's Caddyfile needs `/scan.sh` and `/scan-mdm.sh` routes by hand (otherwise `install.scenery.dev` serves install.sh for them; see the backend `docs/runbooks/release-rollback.md`). `scan-mdm.sh` fetches `scan.sh` from the same tag. The backend answers 426 to `/scan/*` below 2.8.0.

## Inventory (free local mode, plan 1)

`scenery inventory [--json]` (`crates/scenery-cli/src/inventory.rs`) lists this machine's skills, plugins and MCP servers, each with a local basic security check, and uploads nothing. Works with no runner, in free mode and with the full runner (unlike `scan`, it never refuses because `state.db` exists; the collector opens it read-only, only when the file exists). Exit 0 ok, 1 collector error (stderr only), 2 run as root. `--json` prints the `Inventory` (`"schema": 1`); the plain summary is one counts line per client, then one line per item with findings, then how many items were not fully checked. Nothing is hidden on the strength of a local file: a marker file in a skill folder does not exclude it (only `state.db` marks a skill `managed`), and Scenery's own MCP entries (key `scenery`, shim or registry-host entries) are listed with `protected: true` and the check run. A plugin that Scenery turned off (a `local_items` plugin row in state `off`) reads `state: "disabled"` (read from `state.db` the same read-only way as skill rows, never created); a plugin the user disabled themselves keeps its state and shows `enabled: false`. Skills are scanned with symlinks followed (a dev skill linked into `~/.claude/skills` is listed as `claude-code` with the link path; the check and hash run on the target; deduped by canonical path). The check skips what `scenery_core::skill_tree::survey` drops (`.git`, dot-directories, `node_modules`, noise, secret-named files) via the same predicate (`survey_drops`) and does not count them. Output never says "clean" or "safe": no findings is "no known indicators", unreadable is "not fully checked". No hostname or OS username; paths are `~`-masked. Zero footprint is a contract: no `AppState::bootstrap`, no keychain, nothing under the Scenery data dir or AI-client config, no network call (`tests/inventory_footprint.rs` pins it, including the `state.db`-exists case). Modules: `scenery_core::basic_check` (pattern rules ported from the backend scanner's `supplemental.py` plus five `mcp_package.py` rules; `RULESET_VERSION`), `scenery_daemon::managed_paths::inventory` (skills + MCP + the `collect` entry point), `inventory_plugins` (plugins). Each finding also carries a plain-language `remediation` (added after schema 1 shipped, optional, no schema bump; one per rule in `basic_check.rs`). Plugin locations covered: Claude Code (`~/.claude/plugins/installed_plugins.json` + `settings.json` enabledPlugins; `claude-plugins-official` is protected), Codex (`~/.codex/plugins/cache` + `config.toml`; `openai-` protected), Cursor (`~/.cursor/plugins/local/` only, marketplace installs not collected), Gemini CLI (`~/.gemini/extensions`). Ruleset parity: `crates/scenery-core/tests/fixtures/basic_check/supplemental_golden.json` is generated by the backend's `scanner/scripts/export_supplemental_golden.py`; a rule change in the backend is ported by hand here and the fixtures re-copied.

## Free local mode, plan 2 (`scenery local`)

`scenery local` (`crates/scenery-cli/src/local.rs`) lets a user manage skills with no daemon, no backend, no network and no keychain. Commands: `manage --from <inventory.json> (--all | --id <id>...) [--keep <id>...]`, `disable <id>...`, `enable <id>...`, `remove <id>...`, `restore`. Each takes `--json`. The inventory file is the output of `scenery inventory --json` (schema 1). The work is done by `scenery_daemon::managed_paths::local`; the CLI only picks the function for each id and reports.

What "managed" means: one real copy of the skill in `~/.agents/skills/<slug>` and a symlink at `~/.claude/skills/<slug>`. The real copy keeps every file (dot-files, `.git`, `node_modules`, exec bits, inner symlinks stay symlinks). One file is added, `.scenery-managed.json`. A full backup of every original is taken before anything moves; each backup's restore-journal entry is tagged `detail.origin = "local_managed"`, and the `managed` row names its backups. The copy is always built fresh, so hard links become independent files on every manage; extended attributes are kept on macOS but may be lost on Linux. A manage that fails and is undone deletes the backups it took once each original is shown identical to its backup (otherwise the backup is kept and its entry marked `rolled_back`).

Restore returns each skill to where it was, with its current content. If something now sits at the original path, Scenery never writes over it. The copy goes to `~/Scenery-restored/<slug>` instead (then `<slug>-2`, and so on). A removed skill stays restorable: when its name is managed again, its `removed` row moves to a row of its own (kind `removed_skill`, id `removed:<slug>:<token>`, never listed by `inventory`), and restore puts it back at its own original paths (or `~/Scenery-restored`) after the live row. `scenery local restore` runs the same function as `scenery uninstall` in free mode. It deletes a backup only when a row it restored named that exact backup; with data free mode did not make (full-runner journal entries and backups, `merges/`, full-runner tables) it still restores every free-mode item, exits 0, and leaves that data as it is. `scenery uninstall` with any free-mode item present runs the free-mode restore first, in every presence state; if any item fails it stops there with everything kept, otherwise the full uninstall follows, and the full path never replays a `local_managed` journal entry or sweeps a folder whose marker row or sidecar origin is `local_managed`.

Ids: `skill:` goes to the skill functions, `plugin:claude-code:<name>@<marketplace>` to plugin off and on, `mcp:` always gives `paid_only`. MCP servers are listed but not managed in free mode. Protected items give `protected`. Other clients' plugins give `unsupported`. `remove` on a plugin gives `unsupported`.

With a full runner present, `manage`, `remove`, `restore` and skill `disable` refuse ("Scenery is already managing this Mac"). `enable` and plugin off and on still work. `restore` with no `state.db` prints "nothing to restore" and creates nothing.

Exit codes, in order of precedence: 1 at least one `failed`. 3 at least one `changed` or `conflict` (rescan or ask). 2 usage error, run as root, or a full-runner refusal (usage and root always give 2). 0 every result is a success or a no-op. `--json` prints `{"schema": 1, "command", "presence", "results", "set_aside"}`; `set_aside` and `data_kept` are only for `restore`. `data_kept` is always present there: `null` when Scenery's data folder was removed (and on the nothing-to-restore and refused paths), else the `~`-masked data folder path when anything was kept in it. Tests: `crates/scenery-cli/tests/local_footprint.rs` (fixture home, real binary).

## Free local mode, plan 3 (hand-over, presence, `scenery status`)

A daemon that has never been signed in creates only its own data folder: `state.db` (with its wire-baseline rows and `meta.daemon_version`), logs, the lock and the socket. It writes no skill, no plugin or MCP migration backup, uploads nothing (crash reports stay queued) and adds no entry to any AI client config. The one exception is a pkg or MDM install (Enforce mode), where IT chose to wire clients. Its start-up heals touch nothing either: the skill self-heal has no installed skill to push, the native-plugin cleanup has no marker row or journal entry naming a native plugin path (it only removes a sidecar one of those names), the stale `scenery` MCP entry repair is skipped unless this is a pkg install, and the command-skill de-bloat (which deletes `~/.claude/skills/<name>` by name only) is skipped. Built-in skill and migration run at first sign-in, on a blocking thread so the daemon keeps answering clients; discoveries and drift wait until they finish. Every paid path refuses a free-mode skill (the marker row has `origin = 'local_managed'`, or a `local_items` row that is not `removed` or `synced`): the pusher, drift, discoveries, merge, rollback and share leave it alone. A catalog install or an IT revoke of a skill with the same name does not touch it, and an edited free-mode skill is never uploaded.

Hand-over (`managed_paths/local/handover.rs`) runs on each discoveries tick of a signed-in daemon. It takes each `managed` free-mode skill over as the user's own private skill. It registers the tree with `POST /runner/skills/register` (mode `manage`, the tree hash is the idempotency key), installs only the registry's versioned layout under the data dir, then in one SQLite transaction moves the marker row to `auto_managed`, the `local_items` row to state `synced` and records the registered version. The user's files are never overwritten: the compiled `SKILL.md` is never written over the tree, and the only file Scenery writes there is its sidecar. There is no second backup, free mode's backups stay the restore source. If the user edits the skill while it is being registered, hand-over defers to the next tick. The free-mode lock is never held across a network call. A skill with a symlink anywhere in its tree or a detected secret cannot be handed over. It stays free-mode, keeps working locally, is never uploaded, and `scenery doctor` lists it as HELD.

Removing a handed-over skill (an IT revoke, purge or archive, or `scenery skill uninstall`) first backs up the whole folder, every file with no exclusions, through the restore journal. `scenery local restore` and `scenery uninstall` bring the latest content back. A restored handed-over skill also drops its paid copy (install rows, the versioned layout, the kept sources), so no daemon re-projects the registry copy over it. If the user deletes a handed-over skill's folder, drift confirms it, the row becomes `removed` (backups kept, restore still works) and the skill can be reinstalled from the portal.

Presence (`install::presence`): any agent file (pkg plist, per-user plist, brew plist, Linux unit or autostart entry) means `full_runner`, with or without `state.db`. Otherwise no `state.db` means `none`, a `state.db` with an `auth_tokens` row (or one that cannot be read) means `full_runner`, else `free_mode`. `scenery local manage` on a freshly installed full runner with no `state.db` refuses and creates nothing. `scenery scan` now runs on a free-mode Mac and on a Mac with nothing. It opens `state.db` read-only with a 100 ms busy timeout, immutable only when no `-wal` file exists (`scenery_core::state::open_read_only_no_new_files`), so it creates no journal, `-wal` or `-shm` file and never reads past a writing daemon's lock. A read that fails counts as a full runner, and it skips only for a full runner. With leftover data and no agent it says so and tells the user to run `scenery uninstall` or sign in.

`scenery uninstall` order: plan, confirm, stop the daemons, free-mode restore, then the rest. If a daemon cannot be stopped and free-mode data exists, it stops at once and restores and deletes nothing. If the free restore fails part-way it stops there and a second run finishes.

`scenery daemon uninstall --json` (`daemon_uninstall.rs`) removes only the per-user agent that `scenery daemon install` wrote, never the pkg or brew agent and never state or skills. It prints `{"schema": 1, "command": "remove_agent", "removed": bool, "presence": "none|free_mode|full_runner", "message": "..."}` (`presence` is read after the removal, the home is masked as `~`). Exit 0 removed or nothing to remove, 1 the removal failed (JSON still printed), 2 run as root, or the only agent is a pkg or brew one. Without `--json` the text output is unchanged.

`scenery status [--json]` (`status.rs`) is the Mac app's read-only snapshot. It creates no file or folder (no `state.db`, `-wal`, `-shm`, log or lock), makes no network call, never touches the keychain, starts nothing and works with the data folder missing. It opens `state.db` the same way as `scan` and reads it in one read transaction. A value that cannot be read (for example while a daemon holds its write lock past the 100 ms timeout) is null or 0. Then `signed_in` follows presence (true for a full runner), so a failed read never says "signed out", and the text output adds a line saying the state could not be read. Exit 0, or 2 as root (`--json` then prints `{"schema": 1, "command": "status", "error": "run_as_root"}`). Without `--json` it prints one `key: value` line per field, with readable key names (`signed in`, `daemon running`, `managed skills` and so on, not the JSON names). JSON:

```json
{"schema": 1, "command": "status", "presence": "none|free_mode|full_runner",
 "signed_in": false, "user": "<email>" | null, "org": "<org name>" | null,
 "registry": "<url>" | null, "daemon_running": false,
 "install_kind": "pkg|brew|user_agent" | null, "mdm_managed": false,
 "managed": {"skills": 0, "plugins": 0, "mcp": 0},
 "last_sync": "<RFC 3339>" | null,
 "backup_location": "~/Library/Application Support/Scenery/restore-backups" | null,
 "daemon_version": "<semver>" | null}
```

`signed_in` is an `auth_tokens` row, also for tokens left behind with no agent (presence `full_runner`, `install_kind` null). `registry` is that row's URL, else `sync_state.registry_url`. `user` and `org` come from the identity cached at sign-in (`sync_state` key `account_identity`: registry URL, email and org name, never a token). Every sign-in clears it, then fetches `/portal/auth/me` best effort and caches the answer: `auth login`, PAT login, `auth pair`, Claude Code `/mcp` Authenticate (device exchange), `scenery_login` and a `SCENERY_TOKEN` PAT at daemon start. Logout, device revoke and user revoke clear it. They are null when the fetch failed, when nothing is cached (a sign-in made before this release) or when it was cached for another registry. `daemon_running` is a connect to the socket with nothing sent, 500 ms at most. `install_kind` is the first match of pkg plist, brew service, then the per-user agent. `mdm_managed` is a file check of the managed-preferences plist. `managed.skills` counts every skill Scenery manages here, each once by folder name: free-mode skills (managed or turned off), the user's own skills it took over, and catalog skills (skill marker rows other than the built-in skill, `local_items` skills turned off, and active `installed_skills` rows named by their local folder). `managed.mcp` counts every MCP server Scenery manages or brokers, each once by name: MCP marker rows plus `mcp_installations`. `managed.plugins` counts plugin markers plus plugins turned off (a plugin that has both counts twice). `last_sync` is `meta.last_sync_at`. `backup_location` is set when `restore-backups` exists. `daemon_version` is `meta.daemon_version`, which the daemon writes at every start; null means a daemon older than this release or one that has never started (the app uses it to refuse handing a free-mode Mac to an older daemon). Each `status` call connects to the daemon socket once, so the daemon logs one `shim connected` / `shim disconnected` pair per poll. Tests: `status_tests.rs`, `tests/status_footprint.rs` (including a WAL database with a live `-wal`), `tests/identity_cache_cli.rs`.

## Repo marketplace (free mode, phase 1)

`scenery market add|list|refresh|install|update|uninstall|remove` (`crates/scenery-cli/src/market.rs`, logic in `scenery_daemon::market` and `managed_paths::local::market_install`) links public GitHub repos, lists their plugins and skills as a catalog, and installs, updates and uninstalls single skills as free-mode managed skills (a real copy in `~/.agents/skills/<name>`, a Claude Code link, a `local_managed` marker and a `managed` `local_items` row). Each takes `--json`; `install`/`update` take `--accept-findings`. With a full runner every command answers `refused` (exit 2). Exit codes: 1 any `failed`/`repo_not_found`/`rate_limited`; 3 any `has_findings`/`name_taken`/`changed`; 2 usage, root or refused; else 0. `--json` prints `{"schema": 1, "command", "presence", "sources": [...], "results": [{"id", "result", "message", "inventory_id", "content_hash", "findings"}]}`. Sources carry `id` (`owner/repo`), `url`, `commit`, `fetched_at`, `skills_found`, `plugins_found`, `truncated`, `warnings`, `items`; catalog item ids are `market:<owner/repo>:skill:<path>` / `:plugin:<name>`, states `available | installed | update_available | name_taken | not_supported | contents_only`, with a `reason` for the last three (`invalid_name`, `has_symlink`, `root_skill_too_large`, `root_skill_in_plugin_repo`, `external_source`, `plugin_install_later`, ...). A skill at the repo root installs only from a small single-skill repo (at most 200 files and 20 MB, no plugin definition), named after the repo.

Network: only `add` and `refresh` (HTTPS, `api.github.com` and `codeload.github.com`, no auth); `update` installs the last refreshed snapshot. Debug builds only: `SCENERY_MARKET_TEST_ORIGIN=http://127.0.0.1:<port>` redirects both hosts to a local mock; release builds compile the read out. Storage: `<data>/market/` (`sources.json`, `snapshots/<owner>/<repo>/<commit>`, a lock). Market provenance (`origin: local_market`, repo, commit, tree hash, update backups, `updating_to` while an update is swapping) rides in the `local_items` row; the marker stays `local_managed`, so every free-mode skip and the paid-path guards apply unchanged. A market skill is never handed over to sync. An update that dies after the swap leaves `updating_to`; the next market command (or restore) settles the row against the tree.

Restore: a market skill is never copied back to an original path. A tree equal to its installed (or `updating_to`) hash is deleted with its link, marker and row; an edited one moves to `~/Scenery-restored/<slug>[-N]` (listed in `set_aside`); result `removed`. `removed` rows and stashed `removed_skill` rows with market provenance are dropped, their backups (named by the row, `update_backups` included) go with the normal purge. After every item is restored `<data>/market/` is deleted; `scenery local restore` with presence `none` and only `market/` present deletes it (and the empty data dir) and reports `{"id": "market", "result": "removed"}`. Inventory: shared skill items from a repo carry `source` (`origin`, `repo`, `commit`, `item_id`); other items have no `source` key. Fixtures: `apps/macos/Fixtures/runner/market-*.json`, `inventory-market.json`, `local-restore-market.json` (recorded by `app_contract.rs` against a mock repo).

## Scenery for Mac app (free mode, plan 4)

`apps/macos/` is a Swift package (Command Line Tools only, no Xcode, no third-party packages, macOS 12 floor): library `SceneryKit` (models, `RunnerClient` / `ProcessRunnerClient` that runs the bundled helper with `--json`, `Copy` table holding every user-facing string, `Theme`) and the thin executable `SceneryApp` (AppKit lifecycle hosting SwiftUI views; a SwiftUI `WindowGroup` would write a prefs plist at launch). The app talks to the runner only through `Scenery.app/Contents/MacOS/scenery` and never reads the runner's data dir; its own folder is `~/Library/Application Support/dev.scenery.mac/`. Tests: `apps/macos/scripts/test.sh` (wraps `swift test` with the Testing.framework flags the Command Line Tools need and fails when zero tests run). Bundle: `scripts/build-app.sh` → `dist/Scenery.app`, `dist/Scenery-<version>-arm64.dmg` and `dist/BUILD-INFO.txt` (runner version, git commit; `--no-dmg` for the app only; ad-hoc signed, arm64 only). `scripts/test_build_app.sh` builds and checks it on the dev Mac; `scripts/smoke-app-vm.sh <app or dmg>` is the POSIX-sh check for a stock Mac (install to `~/Applications`, helper `inventory --json`, launch, kill, nothing written). Sync hand-over: `ProcessHandoverClient` runs `status --json` and `daemon uninstall --json`; when `status` fails or takes over 5 s at launch, `PlistStatusFallback` routes from the agent plists alone (`detailsKnown == false`), and the leftover-Enable cleanup then removes nothing until a later launch knows the runner is not signed in. Agent removal is judged by the exit code: 0 removed or nothing to remove (record cleared), 1 failed whatever `presence` says (record kept, retried next launch), 2 not the app's agent (record cleared, no removal claimed). A full runner whose `daemon_version` is null or older than the bundled runner gets a Status notice and no row actions. Runner JSON fixtures live once in `apps/macos/Fixtures/runner/` (inventory, local, status and remove-agent) and are checked against the real binary by `crates/scenery-cli/tests/app_contract.rs` (macOS only; a fake `launchctl` first on `PATH`, proven to be the one `PATH` resolves before any runner call, keeps `daemon uninstall` away from the real launchd; on a Mac with the pkg agent or MDM managed-preferences plist the status and remove-agent fixtures are skipped with a printed reason); after a change to `inventory`/`local`/`status`/`daemon uninstall` JSON, regenerate with `SCENERY_UPDATE_APP_FIXTURES=1 cargo test -p scenery-cli --test app_contract`, review the diff, and rerun the Swift tests.

The app looks like the web portal and behaves like a Mac app: the portal wins on colour, shape and density, Apple's guidelines win on behaviour and structure. `Theme` (SceneryKit) holds the portal tokens, mirrored from `scenery-backend/frontend/src/main.css` (dynamic light/dark colours, sizes, radii, borders); `SceneryApp/Style/` holds the reusable types (`ScnButtonStyle`, `ChipView` and `CheckCell`, `.scnCard` / `.scnNotice`, `ScnTextFieldStyle`, sheet chrome, `BrandMark`). The window is a native `NSToolbar` (brand at the leading edge, Status and Enable sync trailing) plus an `NSSplitViewController` with a native sidebar; every toolbar action also has a View menu item with a shortcut (Refresh ⌘R, Show/Hide Sidebar ⌃⌘S), and neither the toolbar nor the split view may autosave (launch writes nothing). The sidebar filter only changes what is displayed. The table is [checkbox] Name · State · [...] (no Client, Check or Actions column, no per-client groups; the checkbox shows only on rows with a bulk action): one row per tool, so copies of a skill, an MCP server or a plugin (name and marketplace) found in several clients merge into one row (`ResultsSections.rows`, `RowPresenter.merge`) that carries every copy's id; selection, the state button, bulk actions and the "..." menu send every id the action applies to, and counts (sidebar, counts line, lead totals) count rows. Merged state: Manage when any copy the runner can manage is unmanaged (a copy the runner turned down as unsupported/refused/not found is remembered, offers no Manage, and the detail page says Scenery does not manage that client's folder yet; Enable stays offered beside Manage for a tool Scenery turned off), else Enable when Scenery turned it off, else Disable. A tool with any check finding shows a warning icon (`exclamationmark.triangle.fill`, red critical or orange) after its name, and its name is dimmed while Scenery has it turned off (the table only shows the state; Scenery itself turns a failing tool off, see below); "not checked" shows nothing in the table. Ticking rows shows a bulk bar (Manage, Disable, Enable, Remove) above it, a click anywhere on a row opens its detail page (Back or Escape returns). The detail page lists "Installed in" (each client with its path), the state, and for a failing tool each finding with what failed, the rule and `file:line`, and "How to fix" (the runner's per-rule `remediation`, an optional field of `scenery inventory --json` that stays schema 1; the app falls back to a generic line without it), per client copy when the copies' findings differ; the report HTML lists the same remediation. Protected (built-in, official, Scenery's own) items are left out of the table, counts, report and lead totals.

Flow (free mode, no question): Welcome has one informed button, "Get started", whose text says what happens (scans this Mac, takes over managing the skills it finds with originals backed up and restorable, turns off what fails the basic check, MCP servers only listed). Launching the app runs no runner command and writes nothing (a saved scan just shows the results). Get started and every Refresh (button, menu, ⌘R) run `AppModel.adoptAll()` when `managementAllowed` (with a full runner it is only a scan): scan; manage every unmanaged skill (`manage --from <scan> --id ...`, no keep; ids change after managing, `skill:claude-code:x` becomes `skill:shared:x`, so it rescans); turn off every failing tool (any finding) that is a managed skill or a plugin the app can disable, except ones the user accepted (below) and ones already off; rescan. A step with nothing to do is not run, so Refresh on an adopted Mac is one scan. The progress line changes per step. A differing-copies conflict in this automatic step opens no sheet: the tool stays unmanaged with its Manage button (the user's own click shows the sheet), is counted as "needs your choice", and is not retried by later automatic runs until its content hash changes. Enable (row, detail page or bulk) of a failing tool asks first (`EnableFailingSheet`, Cancel is the default); a confirmed enable is remembered in `app-state.json` (`acceptedFailing`: item id to content hash; written only after that click, never at launch; the runner's hash is the same before and after disable/enable) so Refresh leaves it on until its content changes. After a run that changed something a dismissible report card sits under the results title (`AdoptionReport`, in memory): skills now managed, the backup folder (the common parent of the runner's `restore-backups/...` paths, Show in Finder off when missing), tools turned off (each opens its detail page), tools needing a choice, the MCP "listed only, a Teams feature" line, and a pointer to Restore original setup. Restore (whole, partial or interrupted) ends on Welcome and nothing auto-runs until Get started is pressed again; it forgets the accepted choices. The error banner's Retry re-runs the adoption run only after a failed adoption run; after a failed Enable/Disable/Remove/Manage it is a plain scan. Marketplace (free mode, results screen only, hidden with a full runner): the sidebar has a "Marketplace" group under the categories (one row per linked repo with its item count, context menu Refresh/Remove, and a non-selectable "Add Repository…" row; the list selects `SidebarView.Item`); a repo's catalog (`Views/Market/CatalogView`) replaces the installed table with the same chrome (checkbox, name with kind label, a muted "in <plugin>" for a plugin's skill and a warning icon for findings, one description line, state: Install / Update buttons, muted Installed / Not supported (reason as tooltip) / Name in use / Contents only), a header with commit, download date, Refresh and a "..." menu (Remove Repository…), and a bulk bar "Install (N)"; a row opens `CatalogDetailView` (Back or Escape returns; plugins list contents, MCP servers and their skills with their own buttons). Sheets: `AddRepositorySheet` (Return adds, Escape cancels, progress and the runner's error inline) and `InstallFindingsSheet` (Return and Escape cancel; "Install anyway" is a click); remove asks through `ConfirmationSheet`. View menu: Add Repository… (⇧⌘N) and Refresh Repository (⇧⌘R), validated like the others. An installed item from a repo shows a "Source" line on its detail page. The empty Marketplace shows an intro card under the installed table (All and Skills). Rulings: system font (SF Pro) with the portal's sizes, SF Mono only for paths and ids; SF Symbols only; the app follows the system light/dark setting and honours Increase Contrast and Reduce Motion; a chip or icon never goes green and nothing implies an item is fine. `apps/macos/scripts/snapshots.sh <dir>` renders every screen and sheet off-screen (light/dark, 1100x680 and minimum size; sheets at their own size) so the look can be reviewed without screen access; look at it after any view change.

## Releasing

After bumping the workspace `Cargo.toml` version, tag `vX.Y.Z` and push the tag
(CI builds a DRAFT release). Then, in your own terminal (it prompts for the
minisign password), run one command:

```bash
SCENERY_MINISIGN_KEY=~/.ssh/scenery-release.key scripts/release.sh vX.Y.Z
```

It preflights (tag on origin, version match, homebrew-tap and scenery-backend
clean on main), waits for the release workflow, runs `scripts/sign-release.sh
--apply-formula` (skipped if already signed), verifies/commits/pushes the
homebrew-tap formula (`scenery X.Y.Z`; refuses weekdays 9am-5pm ET unless
`--force-hours`), and stages the runner on the demo box. Then serve that release's stamped
scripts: `cd ../scenery-backend && SCENERY_RUNNER_TAG=vX.Y.Z ./deploy.sh dev`,
then the same for prod. Resume a failed run
with `--from <preflight|wait|sign|formula|stage>`. Afterwards `brew upgrade
scenery` on spaceghost (see the root CLAUDE.md). Test: `scripts/test_release.sh` and `scripts/test_sign_release.sh`.

## Things to remember (per project conventions)

Before writing code:
1. State how you'll verify the change works (test, bash command, etc).
2. Write the verification first.
3. Implement.
4. Run verification, iterate until green.
5. `cargo clippy` and `cargo fmt` before committing.
6. Commit at each milestone with a clear message.

## Compute budget (binding for M0)

- Daemon idle: <50 MB RSS (target 35–45), <0.1% CPU
- Daemon under load: <100 MB RSS
- Shim: <8 MB RSS, <30 ms cold start, ~2–3 MB stripped binary

## What is NOT in M0 scope

- Windows support (deferred to M2/M3).
- LaunchAgent/systemd unit packaging (deferred to M2).
- OAuth callback listener (deferred to M3).
- Audit upload, registry sync, update check (M1).
- `mcp setup` writing real configs (M1; M0 just validates the wire format hasn't changed).
- Production-quality error handling. Spike-grade is fine.

## What MUST be in M0

1. Workspace builds (`cargo build` green).
2. `scenery` daemon boots, listens on a Unix socket at `~/Library/Application Support/Scenery/agent.sock` (mac) / `$XDG_RUNTIME_DIR/scenery/agent.sock` (Linux), holds at least one stub backend MCP connection.
3. `scenery mcp serve` (shim) connects to the socket, relays an MCP `initialize` handshake + `tools/list` + ≥5 `tools/call` invocations from a real AI client (Claude Code preferred).
4. Killing the daemon mid-session causes the shim to surface a JSON-RPC error (code -32001) containing the `scenery daemon install` hint within 3 seconds. (M0 originally accepted silent in-process fallback; M4 changed the contract — see `context/RUN1_M4_STREAMS.md`.)
5. Daemon idle RSS measured ≤50 MB on macOS arm64. Linux measurement deferred-but-not-blocking.
6. `mcp setup` (or equivalent) demonstrates that the AI client config entry would be `command = "scenery", args = ["mcp", "serve"]`.
