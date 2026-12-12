# Mac App in Teams Mode Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Once a Mac is signed in to Scenery Teams, the app shows the state of every tool on it, lets the user fix what only this Mac can fix, offers off/on for their own skills, links to the portal for the rest, and keeps a menu bar item that lists what needs them.

**Architecture:** The runner computes one sync state per tool from `state.db` plus a per-tick read of the server's discovery statuses, and exposes it through `inventory --json` and a cheap `sync attention --json`. Three new runner commands change things (`sync choose`, own-skill off/on under a runner, `sync now`); the app never writes to client folders itself. The app decodes the new fields, draws them, and adds a Teams-only `NSStatusItem` that reads the runner when opened and when the runner posts a Darwin notification.

**Tech Stack:** Rust (tokio, rusqlite, existing crates only), Swift 5.9 / SwiftUI + AppKit (macOS 12+), one small FastAPI change in `/Users/shadowduck/code/scenery/scenery-backend`.

**Spec:** `docs/superpowers/specs/2026-12-09-paid-app-role-design.md`

## Global Constraints

- Teams mode only. Free mode is unchanged: no menu bar item, nothing in the background, the Teams lock stays.
- The app never writes to a client folder in Teams mode; every change is a runner command.
- No second copy of portal state that the app can edit. No catalog browse or install, no admin decision in the app.
- A skill is never deleted or overwritten. A copy the user does not keep is set aside in the restore backups and comes back on Restore original setup.
- Wording in Teams mode never names an action Teams mode does not offer.
- No timer in the app. The menu reads the runner when opened; the dot follows the runner's notification.
- No new dependencies in either language. Nothing beyond stock macOS on the test Macs (POSIX sh only in scripts).
- New JSON fields are optional and additive; `schema` stays `1`. The backend stays compatible with runners 2.3.0+.
- Home paths in anything printed or uploaded are masked as `~`.
- `Info.plist` minimum stays macOS 12.0.
- Runner tests: `cargo test -p scenery-daemon --lib`, `cargo test -p scenery-cli`, `cargo clippy --workspace -- -D warnings`, `cargo fmt --check`. App tests: `sh apps/macos/scripts/test.sh` (plain `swift test` does not work).
- App fixtures in `apps/macos/Fixtures/runner/` are recorded by `crates/scenery-cli/tests/app_contract.rs`; never hand-write one.
- Never run a runner command, `launchctl` or `brew` against the real home on the dev Mac, and never launch the app there; tests use temp dirs.
- No commits on weekdays 9am-5pm ET. No Claude trailers. Commit to `main` after each task's review.

## Review Focus

- `state.db` locked or missing while `inventory --json` runs: items must come back with no `sync` field, never with a wrong state (today a failed open silently reads everything as `unmanaged`).
- The server-status read fails or times out (offline, 401): the tick still completes, cached statuses are kept, and nothing is shown as approved that the server never said.
- `sync choose` interrupted after the set-aside move and before the next tick: the set-aside copy is recorded for Restore, and a second run is a no-op.
- A skill the user turned off in Teams mode: the next sync tick must not link it back, and Restore must still return it.
- The app launched at login with the keychain locked or the runner not yet started: the menu shows what is wrong, no window opens, no prompt appears.

---

## Sync states (shared vocabulary)

Exact strings of `sync.state`, the rule, and the app's chip. Later tasks refer to this table.

| `state` | Rule (first match wins) | Chip text | Tone |
|---|---|---|---|
| `turned_off` | `local_items` row for the item in state `disabled` or `off` | Turned off | gray |
| `held` | `auto_manage_attempts.status == held`; `reason` = the row's reason | Held: *reason words* | orange |
| `blocked` | attempt `blocked`, or server discovery status `blocked` with `blocked_reason == revoked` (a runner hold reason echoed on the server row is ignored) | Blocked by IT | red |
| `failed` | attempt `failed`, or server status `blocked` for an ingest/scan reason (`scan_rejected`, `secrets_detected`, `invalid_*`, `identity_conflict`, ...) | Couldn't sync | red |
| `rejected` | MCP request status `rejected` | Not approved by IT | red |
| `in_review` | MCP request status `pending`, or discovery status `submitted` | Waiting for IT review | orange |
| `approved` | MCP request status `approved` | Approved by IT | green |
| `synced` | attempt `managed`, or an `auto_managed` marker row (a `local_managed` one is not), or `local_items` state `synced`, or an active `installed_skills` row | Synced | green |
| `tracked` | attempt `tracked`, or any cached server row (reason = its `tracked_reason`) | Seen on this Mac | gray |
| `not_sent` | none of the above (the server has no row) | Not sent yet | gray |

Held reason words: `slug_collision` "copies differ"; `secrets_detected` "contains a secret"; `contains_symlink`, `pack_refused` "links to a file elsewhere"; `suspicious` "flagged by the check"; `duplicate_slug` "same name as another skill"; `unreadable` "can't be read"; anything else "held by Scenery".

---

### Task 1: `status --json` reports an unreadable sign-in

**Files:**
- Modify: `crates/scenery-cli/src/status.rs` (`StatusReport` :61)
- Test: `crates/scenery-cli/src/status.rs` tests, `crates/scenery-cli/tests/app_contract.rs`

**Interfaces:**
- Consumes: the keychain read outcomes in `crates/scenery-core/src/auth.rs` (Found / NotFound / Refused / Locked / Unavailable) and the `auth_tokens` row.
- Produces: `StatusReport.sign_in: &'static str`, one of `ok`, `none`, `unreadable`, `locked`, `missing`. `signed_in` is `true` only for `ok` and `locked`. New fixtures `status-user-agent-sign-in-unreadable.json`, `status-user-agent-sign-in-locked.json`.

- [ ] **Step 1: Failing tests** `status_reports_unreadable_sign_in` (auth row present, fake keychain Refused → `sign_in == "unreadable"`, `signed_in == false`), `status_reports_locked_sign_in` (`locked`, `signed_in == true`), `status_reports_missing_sign_in` (row present, NotFound → `missing`, `false`).
- [ ] **Step 2:** Run; expect FAIL (field absent).
- [ ] **Step 3:** Add the field; map with the same classification doctor's `signed_in` check uses, through one shared function so the two cannot disagree.
- [ ] **Step 4:** Record the two fixtures in `app_contract.rs`. Tests pass.
- [ ] **Step 5:** Commit `cli: status reports an unreadable, locked or missing sign-in`.

### Task 2: The runner caches the server's status for this Mac's discoveries

**Files:**
- Modify (backend): `backend/app/routers/portal_managed_paths_discoveries.py` (GET :336), Test: `backend/tests/test_discoveries_device_filter.py`
- Modify: `crates/scenery-core/src/state.rs` (new table), `crates/scenery-daemon/src/managed_paths/discoveries.rs` (`run_once_with`), Create: `crates/scenery-daemon/src/managed_paths/server_status.rs`
- Test: `crates/scenery-daemon/src/managed_paths/server_status_tests.rs`

**Interfaces:**
- Produces (backend): optional query param `device_id` on `GET /portal/managed-paths/discoveries`; when given, only that device's rows.
- Produces (runner): table `discovery_status(kind TEXT, slug TEXT, source_path TEXT, discovery_id TEXT, status TEXT, tracked_reason TEXT, blocked_reason TEXT, skill_id TEXT, share_status TEXT, request_id TEXT, request_status TEXT, request_decision TEXT, fetched_at INTEGER, PRIMARY KEY(kind, slug, source_path))` and `pub async fn refresh(client: &BackendClient, db: &State, device_id: &str) -> Result<usize>` which replaces the table's rows in one transaction on success and leaves them untouched on any error.

- [ ] **Step 1:** Read the GET handler and report: its pagination (limit, default, max), whether the runner's stored token is accepted by `get_current_portal_user`, and the exact response keys. If the runner's token is not accepted, stop and report.
- [ ] **Step 2 (backend): Failing test** (real DB): two devices of one user each with a discovery; `?status=all&device_id=<a>` returns only device a's row; no param returns both.
- [ ] **Step 3 (backend):** Add the filter. `make test` passes. Commit `Filter a user's discoveries by device`. Do not deploy; the controller deploys to dev before Task 12.
- [ ] **Step 4 (runner): Failing tests** `refresh_stores_one_row_per_discovery` (fake backend returns a skill row with `skill.share_status`, an MCP row with `request{status:"pending"}`, and a row for another device → two rows, the foreign device's row absent even if the server ignores the param), `refresh_failure_keeps_old_rows` (500 → rows unchanged, `Err`), `refresh_follows_pages` (three pages → all rows).
- [ ] **Step 5:** Implement; call it once per discoveries tick after the POST, logging a failure at WARN once per run of failures. One GET sequence per tick, never per item.
- [ ] **Step 6:** Tests pass. Commit `daemon: cache the server's status for this Mac's discoveries`.

### Task 3: One sync state per item in `inventory --json`

**Files:**
- Create: `crates/scenery-daemon/src/managed_paths/sync_view.rs`, Test: `sync_view_tests.rs`
- Modify: `crates/scenery-daemon/src/managed_paths/inventory.rs` (`InventoryItem` :37, `open_marker_db` :422), `crates/scenery-cli/tests/app_contract.rs`

**Interfaces:**
- Consumes: `auto_manage_attempts`, `local_items`, `managed_path_markers`, `discovery_status` (Task 2).
- Produces:
  - `pub struct SyncView { pub state: &'static str, pub reason: Option<String>, pub skill_id: Option<String>, pub discovery_id: Option<String>, pub request_id: Option<String>, pub own: bool }`
  - `pub fn for_item(db: &Connection, kind: &str, slug: &str, source_path: &Path) -> SyncView` implementing the table above; `own` is true for a skill whose marker origin is `auto_managed` or whose `local_items` row is `synced`.
  - `InventoryItem.sync: Option<SyncView>`, serialised only when `Some`; it is `Some` only when the runner is a full runner and the db opened. New fixture `inventory-teams.json` (a synced own skill, a differing held pair, a turned-off skill, a tracked linked-repo skill, an MCP in review, an approved MCP, a plugin).

- [ ] **Step 1: Failing tests**, one per table row, named `state_<name>` (e.g. `state_held_carries_reason`: attempt `held`/`slug_collision` → `state == "held"`, `reason == Some("slug_collision")`), plus `turned_off_wins_over_held`, `own_is_true_only_for_handed_over_skills`, `mcp_in_review_from_request_status`.
- [ ] **Step 2:** Run; expect FAIL.
- [ ] **Step 3:** Implement `for_item`.
- [ ] **Step 4: Failing tests** in inventory: `full_runner_items_carry_sync`, `free_mode_items_have_no_sync`, `locked_db_gives_no_sync_and_no_wrong_state` (hold an exclusive lock on the db; items have `sync == None` and the report carries `"sync_unavailable": true`).
- [ ] **Step 5:** Wire it into `collect()`; add `Inventory.sync_unavailable: bool` (serialised only when true).
- [ ] **Step 6:** Record `inventory-teams.json`. Tests pass. Commit `daemon: per-item sync state in inventory`.

### Task 4: `sync attention`, `sync now` and a change notification

**Files:**
- Create: `crates/scenery-cli/src/sync_attention.rs`, `crates/scenery-daemon/src/notify.rs`
- Modify: `crates/scenery-cli/src/main.rs` (sync subcommands), `crates/scenery-daemon/src/socket_dispatch.rs` (:271 method table), `crates/scenery-daemon/src/managed_paths/auto_manage.rs`, `discoveries.rs`, `crates/scenery-core/src/auth.rs` (call sites only)
- Test: `sync_attention.rs` tests, `socket_dispatch` tests, `app_contract.rs`

**Interfaces:**
- Produces:
  - `scenery sync attention --json` → `{schema:1, command:"sync_attention", sign_in, last_sync, items:[{id, kind, name, state, reason}]}`; `items` holds only states `held`, `failed`, `blocked`, `rejected` and `turned_off` whose off was not the user's own; `id` is the inventory id. Reads `state.db` read-only with the opener `sync status` uses; never scans client folders. Exit 0, or 1 with the db missing or locked. Fixture `sync-attention.json`.
  - `scenery sync now --json` → `{schema:1, command:"sync_now", started:bool, message}`; exit 0 started, 1 runner not running. Socket method `sync/kick` runs one discoveries tick and one sync tick.
  - `notify::post_changed()` posts the Darwin notification `dev.scenery.agent.changed` (`notify_post` from libSystem through an `extern "C"` declaration; no-op off macOS). Posted after a tick in which any attempt row, `discovery_status` row or `local_items` state changed, and when the sign-in state changes.

- [ ] **Step 1: Failing tests** `attention_lists_only_what_needs_the_user`, `attention_ids_match_inventory_ids` (same temp home through both collectors), `attention_with_missing_db_exits_1`, `kick_runs_one_tick` (fake tick counters), `notification_posted_once_per_changed_tick` and `no_notification_when_nothing_changed` (inject a counting poster).
- [ ] **Step 2:** Run; expect FAIL.
- [ ] **Step 3:** Implement. Whether an off was the user's own comes from the row written in Task 6 (`prev_value` key `"by":"user"`).
- [ ] **Step 4:** Record the fixture. Tests pass. Commit `runner: sync attention, sync now and a change notification`.

### Task 5: `sync choose`: the user picks the copy to keep

**Files:**
- Create: `crates/scenery-cli/src/sync_choose.rs`
- Modify: `crates/scenery-cli/src/main.rs`, `crates/scenery-cli/src/local/mod.rs` (`LocalOutcome` :145), reuse the set-aside code path of `local manage --keep`
- Test: `sync_choose.rs` tests, `app_contract.rs`

**Interfaces:**
- Consumes: the free-mode set-aside routine and its restore record (the `set_aside` list of `local manage`).
- Produces: `scenery sync choose --keep <inventory id> --json` → the `local` report shape `{schema:1, command:"sync_choose", presence, results:[{id, result, message}], set_aside:[…]}` with two new `LocalOutcome` values `kept` and `set_aside`. Exit 0 done, 2 refused (not a full runner, not signed in, the id is not in a `held`/`slug_collision` pair), 1 failed. It then sends `sync/kick`. Fixtures `sync-choose.json`, `sync-choose-refused.json`.

- [ ] **Step 1:** Confirm that a copy set aside by `local manage --keep` is returned by `uninstall --yes`, and name the record that makes it so. If it is not, stop and report.
- [ ] **Step 2: Failing tests** `choose_keeps_one_and_sets_the_other_aside` (pair `~/.claude/skills/notes` vs `~/.agents/skills/notes`: kept copy byte-identical, other copy gone from its client folder and present under the restore backups, results `kept` + `set_aside`), `choose_twice_is_a_no_op` (second run exit 2, nothing moves), `choose_refuses_an_id_that_is_not_held`, `choose_refuses_in_free_mode`, `restore_returns_the_set_aside_copy`, `interrupted_choose_is_recorded_for_restore` (fail injection after the move: the restore record already exists).
- [ ] **Step 3:** Run; expect FAIL.
- [ ] **Step 4:** Implement: write the restore record, then move, then kick. Never delete.
- [ ] **Step 5:** Record fixtures. Tests pass. Commit `cli: sync choose keeps one of two differing copies`.

### Task 6: Turn an own skill off and on under a runner

**Files:**
- Modify: `crates/scenery-cli/src/local.rs` (the full-runner refusal for skill `disable`), `crates/scenery-cli/src/local/toggle.rs` (:55), the function `enable_skill_under_runner`
- Test: `crates/scenery-cli/src/local/toggle.rs` tests, daemon reconcile tests, `app_contract.rs`

**Interfaces:**
- Produces: `local disable --json -- <id>` under a full runner succeeds for a skill with `sync.own == true` (result `disabled`), and stays `refused` for any other skill; `local enable` reverses it. The `local_items` row gets state `disabled` and `prev_value` key `"by":"user"`. The daemon reports the skill with track reason `turned_off` and does not link it back. Fixtures `local-disable-teams.json`, `local-enable-teams.json`.

- [ ] **Step 1:** Read `enable_skill_under_runner` and the reconciler, and write in the report how a skill turned off by the check stays off under sync. If nothing keeps it off, stop and report before changing anything.
- [ ] **Step 2: Failing tests** `own_skill_can_be_turned_off_under_a_runner` (links gone from every client folder, canonical copy untouched), `skill_from_the_catalog_cannot_be_turned_off_here` (`refused`), `sync_tick_does_not_link_it_back`, `turn_on_restores_every_link`, `restore_returns_a_turned_off_skill`.
- [ ] **Step 3:** Run; expect FAIL.
- [ ] **Step 4:** Implement through the same mechanism the check's disable uses.
- [ ] **Step 5:** Record fixtures. Tests pass. Commit `cli: turn an own skill off and on under a runner`.

### Task 7: App: decode the new runner data

**Files:**
- Modify: `apps/macos/Sources/SceneryKit/Models/Inventory.swift` (:22), `Models/LocalReport.swift`, `Handover/RunnerStatus.swift` (:24), `Runner/RunnerClient.swift` (:49), `Runner/ProcessRunnerClient.swift`
- Create: `apps/macos/Sources/SceneryKit/Models/SyncState.swift`, `Models/SyncAttention.swift`
- Test: `Tests/SceneryKitTests/SyncStateTests.swift`, `Support/FakeRunnerClient.swift`, `Support/Fixtures.swift`

**Interfaces:**
- Produces:
  - `public enum SyncState: String { case synced, inReview = "in_review", approved, rejected, held, blocked, failed, tracked, turnedOff = "turned_off", notSent = "not_sent", unknown }` (unknown strings decode to `.unknown`).
  - `public struct ItemSync: Equatable, Decodable { state: SyncState; reason: String?; skillId: String?; discoveryId: String?; requestId: String?; own: Bool }`; `InventoryItem.sync: ItemSync?`; `InventorySnapshot.syncUnavailable: Bool` (default false).
  - `public enum SignInState: String { case ok, none, unreadable, locked, missing, unknown }`; `RunnerStatus.signIn: SignInState?`.
  - `LocalOutcome` gains `kept`, `setAside`.
  - `RunnerClient` gains `syncAttention() async throws -> SyncAttentionReport`, `syncNow() async throws -> SyncNowResult`, `chooseCopy(keep id: String) async throws -> LocalCommandResult`, running `sync attention --json`, `sync now --json`, `sync choose --keep <id> --json`.

- [ ] **Step 1: Failing tests** decoding each new fixture (`inventory-teams.json`, `sync-attention.json`, `sync-choose.json`, the two status fixtures), `unknown_sync_state_decodes_as_unknown`, `inventory_without_sync_still_decodes` (every existing inventory fixture).
- [ ] **Step 2:** Run; expect FAIL.
- [ ] **Step 3:** Implement models, client methods, fake-client results and `Fixtures` loaders.
- [ ] **Step 4:** Tests pass. Commit `app: decode per-item sync state and the new runner commands`.

### Task 8: App: the State column and Teams wording

**Files:**
- Create: `apps/macos/Sources/SceneryKit/Results/TeamsStatePresenter.swift`
- Modify: `Results/RowPresentation.swift` (`stateText`, `stateControl`), `Results/DetailPresentation.swift` (single-item `make` :76 gains `teamsMode`), `Copy.swift`, `App/AppModel.swift` (`closeStatus` :1394, `showStatus` :466), `Views/ResultsView.swift` (:136), `Views/ItemDetailView.swift` (:30), `Views/SetupAttentionLines.swift` (:13), `Views/EnableSyncView.swift` (:23), `Snapshot/SnapshotRenderer.swift`
- Test: `Tests/SceneryKitTests/TeamsStatePresenterTests.swift`, `RowPresentationTests.swift`, `CopyTests.swift`, `LaunchRouterTests.swift`

**Interfaces:**
- Produces: `TeamsStatePresenter.chip(_ sync: ItemSync?) -> (text: String, tone: ChipTone)?` implementing the chip columns and held-reason words of the table; `nil` sync gives `nil`. In Teams mode `RowPresentation.stateText` is that text and `stateControl` is `.label(text, tone)` unless the row offers `.turnOn`.

- [ ] **Step 1: Failing tests** one per table row (`chip_for_held_names_the_reason` → `"Held: copies differ"`, orange), `merged_row_shows_the_worst_copy_state` (order: held, failed, blocked, rejected, in_review, turned_off, not_sent, tracked, approved, synced), `free_mode_rows_are_unchanged`.
- [ ] **Step 2: Failing tests** for wording and the Status bug: `teams_mode_hides_the_basic_check_footer` (`.basicCheckScope` not shown when `isTeamsMode`), `teams_attention_line_says_choose_a_copy` (new key `.attentionNeedsChoiceTeams` = "Needs your choice (its copies differ, so open it and choose the one to keep):"), `enable_line_names_the_counts` (`.enableLine1` = "Scenery signs you in, then manages the AI tools counted above."), `see_whats_on_this_mac_shows_the_list` (Settings → Status → `closeStatus()` → `settingsShowing == false`, `route == .results`), `sync_unavailable_shows_a_notice` (new key `.syncStateUnavailable` = "Scenery couldn't read the runner's state. Refresh to try again.").
- [ ] **Step 2b: Failing tests** for what clears a hold and for sign-in: `held_detail_says_what_clears_it` (the detail page shows one line per reason: `slug_collision` "Choose the copy to keep."; `secrets_detected` "Remove the secret from the skill, then refresh."; `contains_symlink`, `pack_refused` "Replace the link with the file itself, then refresh."; `suspicious` "Open the check's findings below."; `duplicate_slug` "Rename one of the skills, then refresh."; `unreadable` "Check the folder's permissions, then refresh."; otherwise "Ask IT about this skill in the portal."), `unreadable_sign_in_shows_a_notice_that_opens_runner_settings` (`RunnerStatus.signIn` `unreadable` or `missing` → a notice "Scenery can't read its sign-in on this Mac. Sign in again to keep syncing." with a button that calls `selectSidebar(.settings)`; `locked` → "The Mac's keychain is locked. Sync resumes when it is unlocked." with no button), `status_screen_does_not_say_signed_in_when_unreadable`.
- [ ] **Step 3:** Run; expect FAIL.
- [ ] **Step 4:** Implement. Add snapshot scenarios `results-teams` and `detail-teams-held` from `inventory-teams.json` with `status-user-agent-signed-in.json`; render them and look at both in light and dark.
- [ ] **Step 5:** Tests pass. Commit `app: tool states and Teams wording in Teams mode`.

### Task 9: App: row actions and portal links in Teams mode

**Files:**
- Create: `apps/macos/Sources/SceneryKit/Config/PortalLinks.swift`
- Modify: `Results/RowPresentation.swift` (`RowAction` :7, `actions`), `Sources/SceneryApp/Style/TableChrome.swift` (`RowActionTitle` :24), `Bridges/ExternalLinks.swift`, `App/AppModel.swift` (`perform` :1120), `Views/StatusView.swift`, `Views/SettingsView.swift`, `Copy.swift`
- Test: `Tests/SceneryKitTests/PortalLinksTests.swift`, `RowActionTests.swift`

**Interfaces:**
- Produces:
  - `RowAction` gains `chooseCopy`, `openInPortal`. Titles: "Choose a copy", "Open in portal".
  - `PortalLinks.url(for item: InventoryItem, registry: URL) -> URL` and `PortalLinks.home|catalog|requestMcp|shareSkills(registry:) -> URL`:
    - skill with `sync.skillId` → `/portal/browse/<skillId>`; other skill → `/portal/skills/mine?source=imported`
    - mcp → `/portal/mcp/imported`; plugin → `/portal/imported`
    - home `/portal/home`; catalog `/portal/skills`; request an MCP server `/portal/mcp/submit`; share `/portal/skills/mine?source=imported`
  - The registry comes from `RunnerStatus.registry` through `AppConfig.registry(override:)`; an invalid one falls back to `AppConfig.defaultRegistry`.
  - Teams-mode actions per row: `.details` always; `.openInPortal` for every state except `not_sent` with no server id; `.turnOff` when `sync.own` and state `synced`; `.turnOn` when `turned_off`; `.chooseCopy` when `held` with reason `slug_collision`.

- [ ] **Step 1: Failing tests** for each URL rule (`skill_with_id_links_to_its_page`, `registry_from_status_is_validated`, …) and each action rule (`own_synced_skill_offers_turn_off`, `catalog_skill_offers_no_turn_off`, `held_pair_offers_choose_a_copy`, `turn_off_runs_local_disable_and_rescans`, `open_in_portal_opens_the_item_url` with an injected opener).
- [ ] **Step 2:** Run; expect FAIL.
- [ ] **Step 3:** Implement. Add an "Open the portal" button to Status and to the Settings Runner section, and a "Share with your team" / "Request an MCP server" pair of links under the list in Teams mode.
- [ ] **Step 4:** Tests pass. Commit `app: off/on for own skills and portal links in Teams mode`.

### Task 10: App: the choose-a-copy sheet

**Files:**
- Create: `apps/macos/Sources/SceneryApp/Views/ChooseCopySheet.swift`, `Sources/SceneryKit/Results/ChooseCopyPresentation.swift`
- Modify: `App/AppModel.swift` (presentations), `Copy.swift`, `Snapshot/SnapshotRenderer.swift`
- Test: `Tests/SceneryKitTests/ChooseCopyTests.swift`

**Interfaces:**
- Consumes: `RunnerClient.chooseCopy(keep:)`, the row's `ids`.
- Produces: `ChooseCopyPresentation { name: String; copies: [Copy] }` where `Copy { id, client, path, modified: Date? }`; `AppModel.requestChooseCopy(_ ids: [String])`, `AppModel.keepCopy(_ id: String) async`, `AppModel.cancelChooseCopy()`.

- [ ] **Step 1: Failing tests** `sheet_lists_each_differing_copy`, `keep_runs_sync_choose_then_rescans`, `refused_choose_shows_the_runner_message_and_changes_nothing`, `sheet_cannot_open_while_busy`.
- [ ] **Step 2:** Run; expect FAIL.
- [ ] **Step 3:** Implement. Title "Choose the copy of *name* to keep"; body "The other copy is moved to your backups. Restore original setup puts it back."; one "Keep this one" button per copy with its client and path, plus "Show in Finder"; Cancel.
- [ ] **Step 4:** Add snapshot scenario `sheet-choose-copy`; render and look. Tests pass. Commit `app: choose which copy of a skill to keep`.

### Task 11: App: the menu bar item

**Files:**
- Create: `apps/macos/Sources/SceneryApp/Shell/MenuBarController.swift`, `Sources/SceneryKit/App/MenuBarModel.swift`, `Sources/SceneryKit/Bridges/RunnerChangeObserver.swift`, `Sources/SceneryKit/Bridges/LoginItem.swift`
- Modify: `Sources/SceneryApp/SceneryApp.swift` (:36, :142-151), `Shell/WindowShell.swift`, `App/AppModel.swift`, `App/AppModel+Runner.swift`, `Copy.swift`
- Test: `Tests/SceneryKitTests/MenuBarModelTests.swift`

**Interfaces:**
- Consumes: `syncAttention()`, `syncNow()`, `PortalLinks.home`, `isTeamsMode`, `reviewTool(_:)`.
- Produces:
  - `MenuBarModel` (`@MainActor`, `ObservableObject`): `visible: Bool` (== `isTeamsMode`), `needsAttention: Bool`, `statusLine: String`, `items: [MenuItem]`, `func reload() async`, `func open(_ item: MenuItem)`.
  - `statusLine`: "Synced *relative time*"; "Sign in again to keep syncing" for `unreadable` or `missing`; "The Mac's keychain is locked" for `locked`; "The runner isn't running" when `sync attention` fails.
  - Menu, top to bottom: status line; "Needs you" header and one line per item (at most 8, then "and *n* more"); Sync now; Open Scenery; Open the portal; Quit Scenery.
  - `RunnerChangeObserver` registers for the Darwin notification `dev.scenery.agent.changed` and calls back on the main actor; `LoginItem.set(_ on: Bool)` uses `SMAppService.mainApp` on macOS 13+ and does nothing on macOS 12.
  - Lifecycle: with `isTeamsMode`, closing the last window does not quit; the app switches to `.accessory` while no window is open and back to `.regular` when one opens. `LoginItem.set(true)` after a successful sign-in; `set(false)` on sign out and on Restore. Launched as a login item (`keyAELaunchedAsLogInItem`), no window opens.

- [ ] **Step 1: Failing tests** `hidden_in_free_mode`, `dot_when_any_item_needs_the_user`, `dot_when_sign_in_is_unreadable`, `status_line_for_each_sign_in_state`, `reload_on_notification_not_on_a_timer` (inject the observer; assert one `syncAttention` call per posted notification and none otherwise), `opening_an_item_shows_its_page` (`route == .results`, the item selected), `sync_now_calls_the_runner_once`, `more_than_eight_items_are_summarised`, `sign_out_turns_the_login_item_off` (inject `LoginItem`).
- [ ] **Step 2:** Run; expect FAIL.
- [ ] **Step 3:** Implement `MenuBarModel`, the observer and `LoginItem`.
- [ ] **Step 4:** Implement `MenuBarController` (an `NSStatusItem` with a template image drawn from the brand mark's silhouette, a dot overlay when `needsAttention`, an `NSMenu` rebuilt in `menuNeedsUpdate`) and the lifecycle changes. Every menu item gets an accessibility label.
- [ ] **Step 5:** Tests pass. Commit `app: menu bar item in Teams mode`.

### Task 12: Prove it on the VM

Done by the controller, not a subagent. Build is signed and notarized (`scripts/build-app.sh` with the `SCENERY_APP_SIGN_ID` and `SCENERY_NOTARY_*` variables).

- [ ] **Step 1:** Deploy the Task 2 backend change to dev. Install the build on `scenerytest` (signed in to dev as the test owner, with the differing `t6-pair` copies and `notes`).
- [ ] **Step 2:** Check in the window: every row has a state; `t6-pair` reads "Held: copies differ"; Choose a copy keeps one, the other is under the restore backups, and after the next tick the row reads Synced; an own skill turns off and back on; the two MCP servers read "Waiting for IT review"; each "Open in portal" opens the right page on dev.
- [ ] **Step 3:** Check the menu bar: the icon appears only when signed in; the dot follows a new differing pair without opening the window; Sync now works; closing the window leaves the icon; sign out removes it.
- [ ] **Step 4:** Restore original setup returns the set-aside copy and the turned-off skill. Record what was seen on the board card; file anything that failed.

## Decisions made in this plan (overrule any of them)

- MCP review status is read from the server once per runner tick, not pushed; a decision by IT can take up to five minutes to show.
- Start at login uses the system login-item API, so it works on macOS 13 and later; on macOS 12 the menu bar item appears only while the app is running.
- While the window is closed in Teams mode the app has no Dock icon, like other menu bar apps.
- "Open in portal" for a member's found MCP server or plugin goes to their own imported list, because the per-item Discovered page is admin-only.
- Off/on in Teams mode is offered only for skills the user handed over from this Mac, not for skills installed from the catalog.
