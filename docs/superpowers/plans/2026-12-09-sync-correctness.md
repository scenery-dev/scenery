# Sync Correctness After Sign-in Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** After a free-mode Mac signs in to Teams, the server learns about every skill and plugin on it on the runner's first tick, and the runner never chooses between differing copies.

**Architecture:** All runner changes are in `crates/scenery-daemon/src/managed_paths/` (the periodic discoveries tick, the free-mode hand-over, the foreign-skill classifier). One backend migration cleans up pre-tenancy platform-wide revocation rows. No app changes; the app plan follows this one.

**Tech Stack:** Rust (tokio, rusqlite), Python/FastAPI + Alembic (backend repo `/Users/shadowduck/code/scenery/scenery-backend`).

**Spec:** `docs/superpowers/specs/2026-12-09-paid-app-role-design.md`, section "Depends on: sync correctness (first plan)".

## Global Constraints

- Nothing on disk in a client folder changes for a skill that is only reported (tracked): no move, no link, no backup.
- A skill is never deleted or overwritten; restore still returns the Mac to its pre-Scenery state.
- Home paths in anything uploaded are masked as `~`.
- The backend stays compatible with released runners (2.3.0+): new discovery fields are optional `detail` keys; a new `kind` or status needs a server-side check first.
- No new dependencies. Tests on the stock Macs use POSIX sh only.
- Runner tests: `cargo test -p scenery-daemon --lib`, `cargo test -p scenery-cli`, `cargo clippy --workspace -- -D warnings`, `cargo fmt --check`.
- Never run a runner command, `launchctl` or `brew` against the real home on the dev Mac; tests use temp dirs.
- No commits on weekdays 9am-5pm ET. No Claude trailers.

## Review Focus

- First tick with an empty policy cache and free-mode rows present: hand-over must still happen in that tick.
- A Mac with 50+ linked-repository skills: one batch, within the existing batch caps, no per-skill network call.
- Two copies that differ where one is in `~/.agents/skills`: neither is converted, uploaded or linked.
- A plugin present only under `~/.claude/plugins/cache/`: reported once, not once per cache version folder.
- An org that legitimately has a platform kill (`/platform/kill-switch`) row: the migration must not remove or re-scope it.

---

### Task 1: Hand-over runs on the first tick

**Files:**
- Modify: `crates/scenery-daemon/src/managed_paths/discoveries.rs` (tick order around :285), `crates/scenery-daemon/src/managed_paths/local/handover.rs` (:316 policy read)
- Test: `crates/scenery-daemon/src/managed_paths/discoveries_wiring_tests.rs`

**Interfaces:**
- Consumes: the cached auto-manage policy written from the discoveries POST response (`auto_manage.rs:278-289`).
- Produces: no new API. Behaviour: within one tick, the hand-over runs after the policy has been cached by that tick's POST.

- [ ] **Step 1: Failing test** `first_tick_hands_over_free_mode_skills`: state with two `local_items` skill rows in state `managed` (no `market` in `prev_value`), empty policy cache, fake backend whose discoveries response enables auto-manage. Run one tick. Assert both rows end `synced` and the fake backend saw two `/runner/skills/register` calls.
- [ ] **Step 2:** Run it; expect FAIL (rows still `managed`, zero register calls).
- [ ] **Step 3:** Reorder the tick so the hand-over runs after the discoveries POST has cached the policy (keep the existing pre-POST call only if a cached policy already exists, so later ticks are unchanged). Do not add a second network call.
- [ ] **Step 4:** Test passes; full daemon lib tests pass.
- [ ] **Step 5:** Commit `daemon: hand over free-mode skills on the first tick`.

### Task 2: Linked-repository and turned-off skills are reported as tracked

**Files:**
- Modify: `crates/scenery-daemon/src/managed_paths/discoveries.rs` (:683-724 skip filter, :592-595), `crates/scenery-daemon/src/managed_paths/foreign.rs` (`Treatment`), `crates/scenery-daemon/src/managed_paths/local/handover.rs` (:358-360 comments only)
- Test: `crates/scenery-daemon/src/managed_paths/discoveries_upload_tests.rs`, `foreign_tests.rs`

**Interfaces:**
- Produces: two new track reasons, exact strings `linked_repo` and `turned_off_by_check`, emitted through the existing `Treatment::Track(reason)` → `detail.tracked_reason`. For `linked_repo`, `detail` also carries `source_repo` (`owner/repo`) and `source_commit` from the row's `market` record.

- [ ] **Step 1:** Read `scenery-backend/backend/app/routers/portal_managed_paths_discoveries.py` and `services/auto_manage.py` to confirm an unknown `tracked_reason` and extra `detail` keys are accepted and that a tracked item gets directive `track`. Write the answer in the task report. If the backend rejects them, stop and report.
- [ ] **Step 2: Failing tests** `linked_repo_skill_is_reported_tracked` (a `local_items` row in state `managed` with a `market` record → one discovery item, `tracked_reason == "linked_repo"`, `source_repo` set, path masked) and `skill_turned_off_by_check_is_reported_tracked` (row in state `disabled` → `tracked_reason == "turned_off_by_check"`). Both assert nothing under the temp home changed (tree hash before == after).
- [ ] **Step 3:** Run; expect FAIL (zero items).
- [ ] **Step 4:** Change the skip filter so these two groups are collected and classified `Track`, and never reach conversion or hand-over. Own free-mode rows stay skipped here (Task 1 covers them).
- [ ] **Step 5:** Add `fifty_linked_repo_skills_go_in_one_batch` (50 rows → one POST).
- [ ] **Step 6:** Tests pass. Commit `daemon: report linked-repository and turned-off skills as tracked`.

### Task 3: Hold both copies when they differ

**Files:**
- Modify: `crates/scenery-daemon/src/managed_paths/discoveries.rs` (`collect_discoveries_in`, :661-676), `crates/scenery-daemon/src/managed_paths/foreign.rs` (:588-629)
- Test: `crates/scenery-daemon/src/managed_paths/foreign_tests.rs`, `auto_manage_tests.rs`

**Interfaces:**
- Produces: when a non-canonical copy is held with reason `slug_collision`, the canonical copy with the same slug is held with the same reason. `auto_manage_attempts` gets one `held` row per copy.

- [ ] **Step 1: Failing test** `differing_copies_hold_the_canonical_copy_too`: `~/.claude/skills/notes` and `~/.agents/skills/notes` with different content, no marker rows. Collect + one auto-manage tick. Assert: two attempts rows, both `held`/`slug_collision`; zero upload/register calls; both folders byte-identical to before; no link created.
- [ ] **Step 2:** Run; expect FAIL (canonical copy converted).
- [ ] **Step 3:** Implement in `collect_discoveries_in`. Identical copies (same content hash) keep today's behaviour.
- [ ] **Step 4:** Add `identical_copies_are_not_held`.
- [ ] **Step 5:** Tests pass. Commit `daemon: hold both copies of a skill when they differ`.

### Task 4: Plugins in the regular scan

**Files:**
- Modify: `crates/scenery-daemon/src/managed_paths/discoveries.rs` (:751-770 batch), reuse `inventory_plugins.rs` for reading `installed_plugins.json`
- Test: `crates/scenery-daemon/src/managed_paths/discoveries_upload_tests.rs`

**Interfaces:**
- Consumes: the plugin reader already used by `inventory` (`inventory_plugins.rs`).
- Produces: discovery items with `kind == "plugin"`, `slug` = `<name>@<marketplace>`, `detail.source` = `claude-code`, one per installed plugin, each tick.

- [ ] **Step 1:** Confirm in the backend that the discoveries endpoint accepts `kind="plugin"` from a 2.3.0+ runner and what it does with it (same files as Task 2 Step 1, plus the `managed_path_discoveries.kind` CHECK in the migrations). If it is rejected, add the smallest backend change (accept and store, status `pending`, no directive) with a real-DB test in `scenery-backend/backend/tests/`, and note that it must deploy before the runner release.
- [ ] **Step 2: Failing tests** `installed_plugins_are_reported_each_tick` (two entries in a temp `installed_plugins.json`, one of them present only under `plugins/cache/<mkt>/<name>/<ver>/` → two items, not three) and `anthropic_official_plugins_are_not_reported` (`*@claude-plugins-official` → zero items).
- [ ] **Step 3:** Run; expect FAIL.
- [ ] **Step 4:** Add plugins to the batch. A plugin from Scenery's own linked-repository marketplace (`scn-*`) is reported with `detail.tracked_reason = "linked_repo"`.
- [ ] **Step 5:** Tests pass. Commit `daemon: report installed plugins in the regular scan`.

### Task 5: Clean up pre-tenancy platform-wide revocations (backend)

**Files (in `/Users/shadowduck/code/scenery/scenery-backend`):**
- Create: `backend/alembic/versions/<next>_scope_legacy_star_revocations.py`
- Modify: `backend/app/routers/portal_sync.py` (stale docstring at :474-476)
- Test: `backend/tests/test_legacy_star_revocations.py`

**Interfaces:**
- Produces: after the migration, an `artifact_revocations` row with `org_id='*'` exists only if it was written by the platform kill switch.

- [ ] **Step 1:** Find how a kill-switch row can be told from a pre-tenancy row (`services/artifact_revocation.py:107-112`, `routers/platform.py:553`, `platform_audit_log`, columns on the row). Write the rule in the task report. **If they cannot be told apart from data alone, stop and report**; do not guess.
- [ ] **Step 2: Failing test** (real DB, no mocks): seed a legacy `'*'` skill row whose skill exists in exactly one org, a legacy `'*'` row whose skill exists nowhere, and a kill-switch `'*'` row. Run the migration. Assert: first row now has that org's id; second row is gone; third is unchanged; a second run changes nothing.
- [ ] **Step 3:** Write the migration (idempotent, with a docstring stating the rule and the row counts it logs).
- [ ] **Step 4:** `make test` passes, including `tests/test_tenancy_isolation.py`.
- [ ] **Step 5:** Commit `Scope pre-tenancy platform-wide revocations to their org`. Do not deploy; the controller reports row counts from a dev dry run to the owner first.

### Task 6: Prove it on the VM

**Files:**
- Create: `scripts/vm/onboard-sync-check.sh` (POSIX sh, read-only checks)

- [ ] **Step 1:** Script reads, on the VM, a copy of `state.db` and the runner log and prints: free-mode rows handed over in the first tick (count), tracked `linked_repo` and `turned_off_by_check` items reported (count), plugin items reported (count), `held` rows for a differing pair (2), and whether either copy's tree hash changed.
- [ ] **Step 2:** The controller (not a subagent) builds the DMG, restores the VM to free mode with differing `notes` copies, signs in again through the app, runs the script, and compares with the portal's Discovered page.
- [ ] **Step 3:** Commit the script.
