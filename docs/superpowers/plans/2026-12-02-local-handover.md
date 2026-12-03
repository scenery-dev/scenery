# Free-Mode Hand-over to Sync Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** When a free-mode user turns on sync, the signed-in daemon takes over their `local_managed` skills as their own private skills without converting them again, without a second backup and without changing a file in them, and until then every paid code path leaves free-mode data alone.

**Architecture:** A new hand-over pass (`managed_paths::local::handover`) runs on each discoveries tick of a signed-in daemon. It registers each `managed` free-mode skill through the existing `POST /runner/skills/register` call, installs only the registry's versioned layout under the data dir, then rewrites the marker row, sidecar and `local_items` row (state `synced`) in one step. Before hand-over, a "never paired" guard keeps an unsigned daemon from touching files, and the paid readers of `managed_path_markers` skip `local_managed` rows. The CLI gets runner presence in `scan`, the fixed uninstall order, and `scenery status --json` for the Mac app.

**Tech Stack:** Rust workspace (`scenery-core`, `scenery-daemon`, `scenery-mcp`, `scenery-cli`), rusqlite, mockito (daemon tests), existing `pack`, `skill_tree`, `conversion`, `local` modules.

**Spec:** `/Users/shadowduck/code/scenery/context/2026-12-01-free-local-app-design.md` (sections "Turning on sync later", "Runner commands", "What managed means in free mode", "Local state", Constraints, Anti-goals). The "unpaired daemon" and status requirements come from `2026-11-28-mac-scanner-app-design.md` item 2. Read both.

**This is plan 3 of 5** (board card "FREE 3"). Plans 1 and 2 (`inventory`, `scenery local`) are done.

## Plan defects / open questions (each resolved as recommended below)

1. **Which registration call.** Auto-manage's `POST /runner/skills/auto-manage` needs a discovery directive; hand-over uses the other existing call, `RegistryClient::register_skill` (`POST /runner/skills/register`, what `authoring::register_and_convert` uses): no discovery, `tree_hash` is the idempotency key, mode `manage` creates this device's install row. No backend change is needed. Both existing callers then convert by installing the registry copy, whose `SKILL.md` is the compiled one (`authoring_tests.rs` seeds "COMPILED body"), so `install_verified_version` cannot be reused as is: hand-over installs the versioned layout only (new `install_layout_only`) and records the registered version so the reconciler never pushes that version over the user's tree.
2. **Bug found: an edited `local_managed` skill is uploaded today.** Under a signed-in daemon, drift classifies it `EditedCatalog` (authorship falls back to Catalog) and uploads it as a branch under its bare slug, or quarantines it in strict mode. A catalog install or revoke of the same slug would also overwrite or delete it through the pusher (`db_owns_path` is true for `local_managed`). Task 2 closes these.
3. **Bug found: an unpaired daemon writes files.** `migrate_existing` copies plugins to `~/.claude/.scenery-backup/<ts>/` before its POST fails, and the built-in skill is written to `~/.agents/skills/` at start. Task 1 adds the guard. Consequence: on a fresh paid install, the built-in skill and plugin/MCP migration now run at sign-in (`auth/reload`) instead of at daemon start. Recommendation: accept. The guard is scoped to "never paired", so a signed-out paid runner with installed skills behaves exactly as today.
4. **`scenery local enable` under a running daemon** runs `recover_interrupted`, which could roll back a daemon conversion in flight. Task 3 adds `enable_skill_under_runner`, which skips it.
5. **Skills that cannot be packed** (a symlink anywhere in the tree, common in `node_modules/.bin`, or a secret) stay `local_managed`, held and listed by `scenery doctor`. They keep working locally and are never synced. Recommendation: accept.
6. **Restore of a handed-over skill** uses free-mode semantics (current content back to the original paths, backups as fallback), not the paid "original from backup, edits saved aside". The free-mode journal entries keep `detail.origin = "local_managed"`, so the full path keeps skipping them and the free restore (which `scenery uninstall` runs first) uses them. What marks a handed-over entry is its `local_items` row in state `synced`; no journal entry is rewritten.
7. **Status user/org:** nothing caches them locally today. `/portal/auth/me` already returns `org_id` / `org_name`; Task 5 caches them at sign-in. A runner signed in before this release shows `user: null` until the next sign-in. Recommendation: accept.
8. **Uninstall order:** with the free restore moved after `stop_daemons`, a failed free restore leaves the agent deregistered; rerunning `scenery uninstall` finishes. Recommendation: accept.
9. **Agent-only removal already exists** as `scenery daemon uninstall`: on macOS it boots out `gui/<uid>/com.scenery.agent` and deletes only `~/Library/LaunchAgents/com.scenery.agent.plist` (never the pkg or brew agent, never state). The existing spelling is kept and gains `--json`; there is no `--agent-only` flag, because the command is already agent-only. Task 4 adds the JSON contract, the root refusal, a seam and the test that free-mode state survives it.
10. **Bug found: presence ignores agents without `state.db`.** `presence::detect_in` returns `None` before it looks at any plist, so on a freshly installed full runner (agent, no `state.db` yet) `scenery local manage` would go ahead. Task 4 checks the agent files first: any agent means `FullRunner`, with or without `state.db`.
11. **Status contract** is the one the Mac-app plan uses (Task 5). Every field can be filled read-only except `user` and `org` on a runner signed in before this release (no local cache; they are `null` until the next sign-in, see 7).

## Global Constraints

- No host dependencies (no `Command::new` of anything not shipped with macOS, no new crates unless unavoidable, no Python/brew/dev tools).
- Scenery never deletes or overwrites a file it did not create, and deletes a Scenery-created tree only after verifying its content exists elsewhere.
- Every path read from a state row is re-validated before use.
- Tests run only in a fixture HOME and never call the real launchctl / brew / systemctl / keychain / network (use the existing test seams; SCENERY_DISABLE_KEYCHAIN=1, SCENERY_REGISTRY_URL=http://127.0.0.1:9, or the in-process fake backend the daemon tests already use).
- The backend API must not need any change.
- Behavior of the paid runner for Macs with no free-mode data stays exactly as it is (exception: defect 3, fresh never-paired installs only).
- No backwards-compat shims.
- Commits carry no AI trailers.
- Docs (CLAUDE.md "Free local mode" section, README) updated in the last task in plain short sentences without em dashes.
- Conventions (from plan 2): tests touching `HOME`/env hold `managed_paths::ENV_MUTEX` (daemon) or `crate::HOME_ENV_LOCK` (cli); clippy and fmt clean; commit on the `free-handover` branch, no commits weekdays 9am-5pm ET; no version bump. New JSON carries `"schema": 1`.

## Review Focus

1. The reconciler's SSE `Install` for the handed-over version arrives before or after the local rewrite: no file in the user's tree is written. (Task 2: `catalog_push_refuses_a_local_managed_dir`; Task 3: `install_of_the_handover_version_writes_nothing`.)
2. The user edits the skill while its registration is in flight: hand-over defers, the baseline never names a tree that is not on disk. (Task 3: `edit_during_registration_defers`.)
3. The app runs `scenery local enable` while the daemon is mid-conversion of another skill: the daemon's conversion is not rolled back. (Task 3: `enable_under_runner_leaves_daemon_conversions_alone`.)
4. IT installs or revokes a catalog skill with the same name as a free-mode skill: the free-mode skill is untouched. (Task 2: `catalog_push_refuses_a_local_managed_dir`, `revoke_of_same_slug_keeps_local_managed_dir`.)
5. Sign-in is cancelled after `scenery daemon install`: the daemon that ran left no file, and `scenery daemon uninstall --json` removes only the user agent and keeps every free-mode item. (Task 1: `unpaired_daemon_touches_nothing`; Task 4: `daemon_uninstall_keeps_free_mode_state`.)

---

### Task 1: A never-paired daemon touches nothing

**Files:**
- Modify: `crates/scenery-daemon/src/managed_paths/mod.rs` (guard + setup), `crates/scenery-daemon/src/lib.rs` (startup block ~405-560), `crates/scenery-daemon/src/auth_dispatch.rs` (`auth/reload`), `managed_paths/discoveries.rs` (`run_once_with`), `managed_paths/drift.rs` (`run_cycle`)
- Test: `crates/scenery-daemon/src/managed_paths/unpaired_tests.rs` (new, `#[path]` from `mod.rs`)

**Interfaces:**
- Produces:

```rust
/// No `auth_tokens` row, no `device_id` / `device_uuid` in `sync_state`, no
/// `installed_skills` row, and no `managed_path_markers` row whose origin is not
/// `local_managed`. A DB error answers `false` (today's behavior). Read-only.
pub fn never_paired(state: &AppState) -> bool;

pub type PendingAlert = Arc<std::sync::Mutex<Option<(String, std::time::Instant)>>>;

/// The start-up work that writes files: `builtin::ensure_builtin_skill`, then
/// `ManagedPathsReconciler::migrate_existing` (with the adoption alert). Runs at
/// most once per process (process-wide `AtomicBool`); returns whether it ran.
/// Honors `SCENERY_DISABLE_FILESYSTEM_RECONCILER` as today.
pub async fn signed_in_setup(state: Arc<AppState>, registry_url: String, alert: PendingAlert) -> bool;
```

- Wiring: `run_daemon` calls `signed_in_setup` in place of the inline builtin and migration blocks, only when `!never_paired`. `auth/reload` spawns `signed_in_setup` when it reports `sync_active: true` (the `PendingAlert` Arc is the one `run_daemon` owns). `discoveries::run_once_with` returns `Ok(0)` before collecting when `never_paired`. `DriftScanner::run_cycle` returns `Ok(CycleStats::default())` when `never_paired` (before `builtin::refresh_if_modified`). The heal, MCP-entry repair, debloat and native cleanup blocks stay as they are (they only touch Scenery's own entries and are no-ops on such a Mac; the footprint test below pins it).

- [ ] **Step 1: Failing tests** (fixture HOME + `AppState::bootstrap_in`, mockito server with one catch-all mock `.expect(0)`):
  - `never_paired_with_only_free_mode_rows` (a skill managed by `local::manage_skill`, a plugin `off` row) → `true`; `never_paired_false_with_token_row`; `never_paired_false_with_installed_skill`; `never_paired_false_with_auto_managed_marker`.
  - `unpaired_daemon_touches_nothing`: HOME with a free-mode managed skill, a turned-off plugin, a real `~/.claude/plugins` marketplace plugin and a `~/.claude.json` MCP entry; snapshot HOME (paths, bytes, modes, link targets) and the rows of `local_items`, `managed_path_markers`, `auto_manage_attempts`, `audit_events` plus the journal; run the extracted startup function, `discoveries::run_once(state, server.url())` and `DriftScanner::run_cycle` → both snapshots identical, catch-all mock hit 0 times, `~/.claude/.scenery-backup` and `~/.agents/skills/authoring-with-scenery` absent.
  - `signed_in_setup_runs_once`: after `save_tokens` + `device_id`, first call returns `true` and the built-in skill exists; second call returns `false`.
- [ ] **Step 2: Run** `cargo test -p scenery-daemon --lib unpaired`. Expected: FAIL to compile.
- [ ] **Step 3: Implement** `never_paired`, `signed_in_setup` and the wiring. Extract the startup file work into `pub(crate) async fn startup_file_work(state: &AppState, registry_url: &str, alert: PendingAlert)` so the test drives exactly what `run_daemon` runs.
- [ ] **Step 4: Run** the tests, then `cargo test -p scenery-daemon`. Expected: PASS (existing startup, discoveries and drift tests sign in first; fix any that relied on unpaired behavior by adding the token row, never by weakening the guard).
- [ ] **Step 5: Commit**: `daemon: a never-paired daemon uploads nothing and writes no file`.

### Task 2: Paid paths leave free-mode skills alone

**Files:**
- Modify: `managed_paths/discoveries.rs` (`collect_discoveries_in`), `drift.rs` (`scan_once`), `pusher.rs` (`push_skill_inner`, `remove_skill_inner`), `skill_merge.rs` (`find_local_skill`, `save_unsynced_branch_edits`, `has_unsynced_branch_edits`), `rollback.rs` (row delete by kind+slug), `scan_collect.rs`, `crates/scenery-mcp/src/authoring_tools.rs` (share)
- Test: the matching `*_tests.rs` files, `scan_collect_tests.rs`, `crates/scenery-mcp/src/authoring_tools_tests.rs`

**Interfaces:**
- Produces:

```rust
// pusher.rs
/// A write or delete aimed at a directory whose marker row is `local_managed`.
#[derive(Debug)]
pub struct FreeModeSkill { pub path: PathBuf }
impl std::error::Error for FreeModeSkill {}  // Display: "managed in free mode; Scenery syncs it shortly"

// marker.rs
pub fn is_local_managed_path(conn: &Connection, dir: &Path) -> bool; // DB row only, canonicalised lookup
```

Every reader of `managed_path_markers` or an origin value, with its decision (before hand-over the row is `local_managed`; after, `auto_managed` with a `synced` `local_items` row):

| Reader | Decision |
|---|---|
| `marker::db_ownership_in` | Unchanged (Verified / EditedOwn, so discovery skips it). |
| `discoveries::collect_discoveries_in` | Also skip the canonical path of every `local_items` skill row whose state is not `removed` (closes the window where `enable` has moved the tree back but not yet written the marker row). |
| `auto_manage::act_on` | Unchanged: acts only on discovered paths. |
| `drift::scan_once` | Omit rows with origin `local_managed` (no hash, upload, link check, quarantine, report or "deleted" drop). After hand-over: normal own-skill drift. |
| `local_edits::authorship` | Unchanged: not reached for `local_managed`; after hand-over `auto_managed` is Own. |
| `pusher::push_skill_inner` / `remove_skill_inner` | Return `Err(FreeModeSkill)` before any write or delete when the canonical row is `local_managed`. Covers catalog installs, revokes, heal and `own_uninstall::uninstall_projection_detailed` (so `scenery skill uninstall <slug>` fails with that message). |
| `pusher::provenance_for`, `back_up_own_skill_before_removal` | Unchanged (not reached). |
| `reconciler::marker_present_for_slug` / phantom check | Unchanged: phantom needs a pending takeover, which free mode never writes. |
| `reconciler::live_edit_pending` | Unchanged. |
| `skill_merge::find_local_skill`, `save_unsynced_branch_edits`, `has_unsynced_branch_edits` | Skip `local_managed` rows, like `builtin` (merge/share/history/rollback answer as for an unknown skill). |
| `own_uninstall` | Unchanged (pusher guard). |
| `rollback.rs` delete by kind+slug | Add `AND (origin IS NULL OR origin != 'local_managed')`. |
| `migrator` | Unchanged: plugins and MCP only. |
| `native_cleanup` | Unchanged: Anthropic plugin paths only. |
| `builtin` | Unchanged: its own row. |
| `scenery-mcp` `authoring_tools::registry_identity`, `note_uploaded` | Unchanged. Share of a folder whose row is `local_managed` refuses with "Scenery is still setting this skill up for sync; try again in a few minutes." Check is unchanged. |
| `scenery-mcp` `tools::has_native_copy` | Unchanged (read-only, installed skills only). |
| `scan_collect::collect_for_scan` (org scan) | A skill whose real `state.db` (opened read-only, only if it exists) has a `local_managed` row at its exact path is reported as a plain skill: drop the `unverified_managed_marker` suspicious detail and use its classifier detail instead. Never skipped. |
| `inventory` | Unchanged (a marker row means `managed`; a `synced` skill is `managed`). |
| cli `uninstall.rs`, `uninstall_free.rs` | Unchanged here; Task 4 covers the order and the `synced` case. |
| cli `main.rs` doctor count, `skill uninstall` leftover check | Unchanged (the pusher guard answers `skill uninstall`). |
| `local/*` | Task 3 (`synced`). |

- [ ] **Step 1: Failing tests:**
  - discoveries `free_mode_rows_are_never_discovered`: a `managed` row with its marker row deleted (the `enable` window) → no item; a `removed` row whose name the user re-created → discovered.
  - drift `drift_ignores_local_managed_skills`: edited `local_managed` skill, signed in, strict mode cached → `scan_once` has no outcome for it, versions/local and drift-report mocks `.expect(0)`, tree byte-identical.
  - pusher `catalog_push_refuses_a_local_managed_dir`: `push_skill_files("a", …)` → `Err` downcasting to `FreeModeSkill`, tree, sidecar and link identical; `revoke_of_same_slug_keeps_local_managed_dir` (`remove_skill_for_revoke`) → same.
  - skill_merge `branch_tools_ignore_local_managed` (`find_local_skill` → `None`; `save_unsynced_branch_edits` → empty).
  - rollback `migrate_rollback_keeps_local_managed_row`.
  - scan_collect `free_mode_skill_is_reported_plain_not_suspicious` (with and without a real `state.db`; without one the sidecar alone still gives `unverified_managed_marker`).
  - mcp `share_refuses_local_managed_folder`.
- [ ] **Step 2: Run** `cargo test -p scenery-daemon --lib managed_paths` and `cargo test -p scenery-mcp authoring`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test -p scenery-daemon` and `cargo test -p scenery-mcp`. Expected: PASS.
- [ ] **Step 5: Commit**: `daemon: paid paths never upload, overwrite or delete a free-mode skill`.

### Task 3: Hand-over

**Files:**
- Create: `crates/scenery-daemon/src/managed_paths/local/handover.rs` (+ `handover_tests.rs`)
- Modify: `crates/scenery-core/src/local_state.rs`; `managed_paths/local/{mod,restore,recover,ops,toggle,remove}.rs` (`synced`); `crates/scenery-daemon/src/sync/reconciler.rs`; `managed_paths/discoveries.rs` (call the tick); `crates/scenery-cli/src/local.rs` (`enable` with a full runner)

**Interfaces:**
- Consumes: `RegistryClient::register_skill(RegisterSkillRequest { mode: "manage", .. })`, `auto_manage::{record_attempt, should_attempt, skills_enabled, OWNER_NAMESPACE_KEY, MAX_CONVERSIONS_PER_TICK}`, `scenery_core::pack::pack_dir_to_tar_gz_no_links`, `skill_tree::survey`, `marker::{set_marker_provenance, set_tree_baseline, update_db_marker_installation_id, write_file_marker_with}`, `local_edits::note_snapshot`, `local::{lock::try_lock_commands, ops::validate_row}`, Task 2's `FreeModeSkill`.
- Produces:

```rust
// scenery_core::local_state
pub const STATE_SYNCED: &str = "synced"; // a free-mode skill handed over to sync

// managed_paths::local
pub const HANDOVER_VERSION_KEY_PREFIX: &str = "local_handover_version:"; // sync_state key = prefix + slug

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct HandoverSummary { pub handed_over: usize, pub finished: usize, pub held: usize,
    pub blocked: usize, pub deferred: usize, pub failed: usize, pub unauthorized: bool }

pub async fn run_handover_tick(state: &Arc<AppState>, registry_url: &str) -> HandoverSummary;
/// Was `version` of local skill `local_name` registered by hand-over from the live tree?
pub fn is_handover_version(state: &AppState, local_name: &str, version: &str) -> bool;
/// `enable_skill` without `recover_interrupted` (conversion intents belong to the daemon).
pub fn enable_skill_under_runner(state: &AppState, home: &Path, id: &str) -> LocalResult;

// sync::reconciler
/// Revoke gate, then flip to or download-and-install `version` into
/// `<root>/skills/<local_name>/`, record `installed_skills`, report `installed`.
/// Never touches `~/.agents` or `~/.claude`. `install_verified_version` calls it, then pushes.
pub(crate) async fn install_layout_only(installation_id: Uuid, local_name: &str, version: &str,
    state: &Arc<AppState>, registry_url: &str) -> Result<()>;
```

`run_handover_tick`, in order (nothing in the user's tree but the sidecar is ever written; no journal entry and no backup are created):
1. Return the default summary unless an `auth_tokens` row exists for `registry_url`, `device_id` is set, and `skills_enabled(state.cached_auto_manage_policy())`.
2. `try_lock_commands`; busy → `deferred += 1`, return.
3. Finish: every `synced` row whose canonical sidecar origin is not `auto_managed` gets its sidecar rewritten from the marker row (`finished`).
4. Candidates: `kind = 'skill'`, state `managed`, `prev_value` not an in-flight op record, ordered by id, at most `MAX_CONVERSIONS_PER_TICK`. For each, re-validate the row (`validate_row`), require a real directory (not a symlink) at `~/.agents/skills/<slug>` whose marker row is `local_managed`; otherwise `failed` and nothing changes.
5. `survey` the tree. Newest mtime within 600 s → `deferred`. `!should_attempt(slug, canonical, hash)` → skip. `<ns>~<slug>` revoked → `record_attempt(Revoked)`, skip.
6. Pack. `PackRefused` → `record_attempt(Held, "contains_symlink" | "pack_refused")`, `held`.
7. `register_skill` (blocking client on `spawn_blocking`). Transport error → `record_attempt(Failed, "upload_failed")` (backoff). Refusals map as `auto_manage::refused` does: 401 → `unauthorized`, stop the tick; 403 `auto_manage_disabled` → cache the policy off, stop; others → Blocked / Failed. Outcome `blocked` / `revoked` → record, `blocked`. The skill stays `local_managed` in every one of these cases.
8. `survey` again: hash differs from the uploaded one → `deferred` (the next tick registers the new tree as a new version of the same skill id).
9. Set `OWNER_NAMESPACE_KEY`; `record_skill_local_name(skill_id, slug)` when they differ; `own_uninstall_outbox::clear` for both.
10. `install_layout_only(installation_id, slug, version)`. Error → `record_attempt(Failed, "install_failed")`, the skill stays `local_managed`.
11. One SQLite transaction: marker row `origin = auto_managed`, `skill_id`, `skill_uuid`, `tree_hash` = uploaded hash, `hash_version = 2`, `installation_id`, `source_sha256` = SHA-256 of `SKILL.md`; `local_items` state `synced` (paths and `prev_value` unchanged); `sync_state[HANDOVER_VERSION_KEY_PREFIX + slug] = version`; `note_snapshot(skill_id, Some("own"), None, Some(version))`.
12. Rewrite the sidecar with the same provenance, keeping `migrated_at`. `record_attempt(Managed)`; audit event `skill_handed_over` `{slug, skill_id, version, tree_hash}`.

Crash safety: before step 11 nothing outside the data dir changed, and a retry re-registers with the same `tree_hash` (backend answers `idempotent: true`, same ids). After step 11, step 3 finishes the sidecar.

Other changes:
- `discoveries::run_once_with` calls `run_handover_tick` after the `never_paired` check, before collecting (so it runs even when nothing is discovered). The upload memo is not affected.
- `install_verified_version`: when `is_handover_version(state, skill_id, version)`, skip `push_skill_to_claude` and record `ProjectionOutcome::Ok`.
- `local/*`: `synced` is handled like `managed` everywhere except: `disable_skill` / `remove_skill` on `synced` → `Refused` "This skill syncs with your organization now; manage it in Scenery."; `restore` treats it like `managed` and also deletes its marker row when origin is `auto_managed` and the row is `synced`, and deletes the `HANDOVER_VERSION_KEY_PREFIX` key.
- cli `local.rs`: with presence `FullRunner`, skill `enable` calls `enable_skill_under_runner`.
- A `disabled` skill stays in `<data>/disabled/<slug>` and is never a candidate. `removed` rows, `removed_skill` rows and plugin `off` rows are never touched.

- [ ] **Step 1: Failing tests** (`handover_tests.rs`, fixture as `authoring_tests.rs`: mockito, `save_tokens` + `device_id`, cached policy on, registry version seeded at `skills/a/versions/1.0.0` with a different "COMPILED body" `SKILL.md`; register mock answers `{"outcome":"managed","skill_id":"ns~a","skill_uuid":"<uuid>","owner_namespace":"ns","version":"1.0.0","installation_id":"<uuid>"}`):
  - `hands_over_without_touching_files`: managed skill with `.git/HEAD`, `node_modules/x/y.js`, `.DS_Store`, `.env`, an exec-bit script → `handed_over == 1`; every file's bytes and mode identical except `.scenery-managed.json`; sidecar and marker row `origin == "auto_managed"`, `skill_id == "ns~a"`, marker `tree_hash` == `survey(canonical).tree_hash`; row state `synced`; journal entry count and `restore-backups/` listing unchanged; `~/.claude/skills/a` still a symlink to the canonical path; `installed_skills` has `a` at `1.0.0`.
  - `pack_drops_noise_but_disk_keeps_it`: the tar from `pack_dir_to_tar_gz_no_links(canonical)` has `SKILL.md` and `scripts/run.sh`, not `.git/HEAD`, `.DS_Store` or `.env`; the disk still has all of them.
  - `second_tick_registers_nothing` (register mock `.expect(1)` over two ticks).
  - `offline_changes_nothing` (`SCENERY_REGISTRY_URL`-style dead URL) → HOME and row snapshot identical, attempt `failed` with `next_try_at` in the future.
  - `crash_after_registration_is_idempotent` (hook stage `AfterRegister`) → nothing changed locally; next tick with `"idempotent": true` → `synced`, the same `skill_id`.
  - `crash_after_commit_finishes_the_sidecar` (stage `AfterCommit`) → row `synced`, sidecar still `local_managed`; next tick: no register call, sidecar `auto_managed`, `finished == 1`.
  - `edit_during_registration_defers` (hook after register writes a file) → `deferred == 1`, row `managed`, marker `local_managed`.
  - `disabled_skill_waits_until_enabled`: `disable_skill` → tick: no register; `enable_skill_under_runner` → tick: `synced`.
  - `symlink_inside_is_held`: inner symlink → `held == 1`, register `.expect(0)`, still `local_managed`.
  - `org_auto_manage_off_does_nothing` (cached policy off) → register `.expect(0)`.
  - `removed_rows_and_off_plugins_untouched`.
  - `install_of_the_handover_version_writes_nothing`: after hand-over, `install_verified_version(id, "a", "1.0.0", .., Some(&pusher))` → canonical `SKILL.md` bytes unchanged.
  - `restore_after_handover_returns_current_content`: manage from `~/.claude/skills/a`, hand over, edit, `restore_all` → `~/.claude/skills/a` real dir with the edited bytes, `~/.agents/skills/a` gone, marker row and handover key gone.
  - `disable_and_remove_refuse_synced`.
  - `enable_under_runner_leaves_daemon_conversions_alone`: a conversion intent file and staging dir for slug `b` exist → `enable_skill_under_runner("skill:shared:a")` → `Enabled`, intent and staging still present.
  - cli `local_tests.rs` `enable_with_full_runner_keeps_conversion_intents`.
- [ ] **Step 2: Run** `cargo test -p scenery-daemon --lib handover`. Expected: FAIL to compile.
- [ ] **Step 3: Implement.** Crash and edit points are a private `HandoverHooks { crash: fn(HandoverStage) -> bool, after_register: fn(&Path) }` on an inner `run_handover_tick_with`, as in `local/restore.rs`.
- [ ] **Step 4: Run** `cargo test -p scenery-daemon`, `cargo test -p scenery-core local_state`, `cargo test -p scenery-cli local`. Expected: PASS.
- [ ] **Step 5: Commit**: `daemon: hand free-mode skills over to sync without converting them again`.

### Task 4: Presence, uninstall order, scan in free mode, agent-only removal

**Files:**
- Modify: `crates/scenery-cli/src/install/presence.rs` (`detect_in`), `crates/scenery-cli/src/uninstall.rs` (`run_with_system_plist`), `crates/scenery-cli/src/scan/mod.rs` (`run_to`, `ScanEnv`), `crates/scenery-cli/src/install/{mod,macos,linux}.rs` (`uninstall`), `crates/scenery-cli/src/main.rs` (`DaemonCommand::Uninstall { json }`)
- Test: `install/presence_tests.rs`, `uninstall_free_tests.rs`, `scan/scan_tests.rs`, `crates/scenery-cli/tests/scan_footprint.rs`, `install/macos.rs` tests

**Interfaces:**
- Consumes: `install::presence::detect_in`, Task 3's `STATE_SYNCED`.
- Produces:

```rust
// presence.rs: order of checks in detect_in
// 1. any agent file (pkg plist, user plist, brew plist, Linux units) -> FullRunner
// 2. no state.db -> None
// 3. auth_tokens row or unreadable state.db -> FullRunner, else FreeMode

// scan/mod.rs: ScanEnv gains
pub system_plist: PathBuf; // production: scenery_core::pkg_mode::SYSTEM_PLIST_PATH

// install/mod.rs
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentRemoval { Removed, NothingToRemove }
/// Removes only the per-user agent `scenery daemon install` created
/// (macOS `~/Library/LaunchAgents/com.scenery.agent.plist`, Linux its systemd
/// unit and autostart entry). Never the pkg or brew agent, never state.
pub fn uninstall() -> Result<AgentRemoval>;

// install/macos.rs
fn uninstall_with(plist: &Path, loaded: bool, uid: u32, launchctl: &dyn Fn(&[&str]) -> Result<()>) -> Result<AgentRemoval>;
```

- CLI spelling (existing, kept): `scenery daemon uninstall [--json]`. With `--json` it prints `{"schema": 1, "command": "remove_agent", "removed": bool, "presence": "none|free_mode|full_runner", "message": "<one sentence>"}`, `presence` read after the removal. Exit 0 when removed or nothing to remove, 1 when removal failed, 2 when refused (run as root). Without `--json` it prints today's lines.
- Uninstall order: confirm, then `stop_daemons`, then `free::restore_before_full`, then the rest. A free restore failure returns the error with everything kept, as today. A `#[cfg(test)]` step log (a `static Mutex<Vec<&'static str>>` pushed by both steps) makes the order testable.
- `scan`: "runner already installed" only when `detect_in(root, home, &env.system_plist, xdg) == FullRunner`. `None` and `FreeMode` scan. The scan still never bootstraps state and never writes under the data dir.
- `macos::uninstall()` calls `uninstall_with(&plist_path()?, service_is_loaded(uid), uid, &launchctl)`.

- [ ] **Step 1: Failing tests:**
  - presence `user_plist_without_state_db_is_full_runner`, `pkg_plist_without_state_db_is_full_runner`, `brew_plist_without_state_db_is_full_runner`; existing `no_state_db_is_none` still passes (no agent files). cli local `manage_refuses_on_fresh_full_runner_without_state_db` (exit 2, no `state.db` created).
  - `free_restore_runs_after_daemons_stop` (step log == `["stop_daemons", "free_restore"]`).
  - `full_uninstall_after_handover_restores_originals`: fixture of a skill managed from `~/.claude/skills/a`, then handed over (marker `auto_managed`, row `synced`, handover key, `installed_skills` row, `skills/a/versions/1.0.0`, auth row), edited → `uninstall --yes --local-only` → `~/.claude/skills/a` real dir with the edited bytes, `~/.agents/skills/a` gone, no `.scenery-managed.json` left, exit Ok.
  - scan `scan_runs_in_free_mode` (state.db with only `local_items` rows, dry run → exit 0, the skills listed); `scan_skips_with_full_runner` (auth row); existing `scan_skips_when_runner_present` still passes (empty `state.db` is unreadable, so FullRunner).
  - `scan_footprint.rs` `free_mode_state_db_is_not_modified` (bytes and mtime of `state.db` unchanged, no new path under the data dir).
  - macos `daemon_uninstall_keeps_free_mode_state`: fixture HOME with free-mode data, a fake `com.scenery.agent.plist` and a fake brew plist; fake launchctl records argv → returns `Removed`, user plist gone, argv `["bootout", "gui/<uid>/com.scenery.agent"]`, the brew plist, every other path and `state.db` byte-identical. `daemon_uninstall_with_nothing_installed` → `NothingToRemove`, launchctl not called.
  - cli `daemon_uninstall_json_shape` (`"command": "remove_agent"`, `"schema": 1`) and `daemon_uninstall_refuses_root` (exit 2, nothing called).
- [ ] **Step 2: Run** `cargo test -p scenery-cli presence uninstall scan` and `cargo test -p scenery-cli --test scan_footprint`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test -p scenery-cli`. Expected: PASS.
- [ ] **Step 5: Commit**: `cli: presence sees agents first; uninstall stops daemons before the free restore; scan runs in free mode; daemon uninstall --json`.

### Task 5: `scenery status --json`, then docs

**Files:**
- Create: `crates/scenery-cli/src/status.rs` (+ `status_tests.rs`), `crates/scenery-cli/tests/status_footprint.rs`
- Modify: `crates/scenery-core/src/auth.rs` (`UserInfo`, identity cache), `crates/scenery-core/src/state.rs` (`socket_path_in`, `clear_device_session`), `crates/scenery-cli/src/main.rs` (`Command::Status`, sign-in sites), `CLAUDE.md`, `README.md`

**Interfaces:**
- Produces:

```rust
// scenery_core::auth
pub struct UserInfo { pub id: String, pub email: String, pub display_name: String,
    #[serde(default)] pub org_id: Option<String>, #[serde(default)] pub org_name: Option<String> }
pub const ACCOUNT_IDENTITY_KEY: &str = "account_identity"; // sync_state JSON
pub fn remember_identity(state: &AppState, registry_url: &str, user: &UserInfo) -> Result<()>;
// cleared by clear_device_session (logout, device revoke) and handle_user_revoked

// scenery_core::state
pub fn socket_path_in(root: &Utf8Path) -> Utf8PathBuf; // AppState::socket_path() delegates to it

// scenery-cli status.rs (new top-level command; today there is no `scenery status`,
// only `auth status` and `sync status`, which bootstrap state and call the network)
pub struct StatusArgs { pub json: bool }
pub(crate) struct StatusEnv { pub euid: u32, pub home: PathBuf, pub root: Utf8PathBuf,
    pub system_plist: PathBuf, pub managed_prefs_plist: PathBuf, pub socket: PathBuf }
pub fn run(args: StatusArgs) -> Result<i32>;
pub(crate) fn collect(env: &StatusEnv) -> StatusReport;
```

- `remember_identity` is called wherever `AuthClient::me` succeeds right after `save_tokens` (`auth login`, pairing, PAT login).
- JSON (`--json`), the contract the Mac-app plan uses:

```json
{"schema": 1, "command": "status", "presence": "none|free_mode|full_runner",
 "signed_in": false, "user": "<email>" | null, "org": "<org name>" | null,
 "registry": "<url>" | null, "daemon_running": false,
 "install_kind": "pkg|brew|user_agent" | null, "mdm_managed": false,
 "managed": {"skills": 0, "plugins": 0, "mcp": 0},
 "last_sync": "<RFC3339>" | null,
 "backup_location": "~/Library/Application Support/Scenery/restore-backups" | null}
```

- Sources, all read-only, no network, no keychain, never creates `state.db` or starts anything (`state.db` opened read-only, 100 ms busy timeout, only if it exists):
  - `presence`: `detect_in` (Task 4 order).
  - `signed_in`: an `auth_tokens` row exists. `registry`: that row's `registry_url`; else `sync_state.registry_url`; else `null`.
  - `user` / `org`: `email` / `org_name` from `ACCOUNT_IDENTITY_KEY` when signed in and its `registry_url` equals `registry`; else `null` (always `null` for a sign-in made before this release, see defect 7).
  - `daemon_running`: a Unix-socket connect to `socket` (`socket_path_in(root)`) succeeds within 500 ms; nothing is sent.
  - `install_kind`, first match: system plist → `pkg`; a brew plist (`BREW_PLIST_FILENAMES`, Linux brew unit) → `brew`; `com.scenery.agent.plist` (Linux unit or autostart entry) → `user_agent`; else `null`.
  - `mdm_managed`: `managed_prefs_plist` exists (production: `MANAGED_PREFS_DOMAIN` + `.plist`; a file check, no `defaults` call).
  - `managed.skills`: skill marker rows with origin `local_managed` or `auto_managed`, plus `local_items` skill rows in state `disabled`. `managed.plugins`: plugin marker rows plus `local_items` plugin rows in state `off`. `managed.mcp`: `mcp` marker rows (always 0 in free mode).
  - `last_sync`: `meta.last_sync_at` (unix seconds, the value `doctor` reads) as RFC 3339 UTC; `null` when absent.
  - `backup_location`: `~`-masked `<root>/restore-backups` when it exists; else `null`.
- Without `--json`: one `key: value` line per field. Exit 0; 2 when run as root (`--json` then prints `{"schema": 1, "command": "status", "error": "run_as_root"}`) or on a usage error.

- [ ] **Step 1: Failing tests:** `status_with_nothing_creates_nothing` (presence `none`, every nullable field `null`, no data dir created); `status_counts_free_mode_items` (2 managed, 1 disabled skill, 1 plugin off → `skills == 3`, `plugins == 1`, `mcp == 0`); `status_signed_in_shows_identity` (identity for another registry → `user: null`); `status_install_kind_precedence` (pkg over brew over user agent; none → `null`); `status_agent_without_state_db_is_full_runner`; `status_mdm_from_prefs_file`; `status_daemon_running_detects_socket` (bind a `UnixListener` in a short temp dir); `status_last_sync_is_rfc3339`; `status_refuses_root` (exit 2); `status_json_keys_are_exactly_the_contract` (sorted key list equals the 13 keys above); core `remember_identity_round_trips_and_logout_clears_it`; `user_info_parses_org_fields`. `status_footprint.rs` (real binary, fixture HOME, `SCENERY_DISABLE_KEYCHAIN=1`, `SCENERY_REGISTRY_URL=http://127.0.0.1:9`): exit 0, valid JSON, HOME snapshot unchanged, for no data and for a free-mode data dir.
- [ ] **Step 2: Run** `cargo test -p scenery-cli status` and `cargo test -p scenery-core auth`. Expected: FAIL.
- [ ] **Step 3: Implement** the command; then docs: CLAUDE.md gains "Free local mode, plan 3 (hand-over)" (never-paired guard, hand-over steps, `synced`, what is held, uninstall order, scan presence, `daemon uninstall` for a cancelled sign-in, `status --json` fields); README adds `scenery status`. Plain short sentences, no em dashes.
- [ ] **Step 4: Run** `cargo test --workspace`, `cargo clippy --workspace --all-targets`, `cargo fmt --check`; `otool -L target/debug/scenery` lists only system libraries; `grep -n "Command::new" crates/scenery-cli/src/status.rs crates/scenery-daemon/src/managed_paths/local/handover.rs` prints nothing.
- [ ] **Step 5: Commit**: `cli: scenery status --json for the Mac app; docs for free-mode hand-over`. Move the board card "FREE 3" to Done.
