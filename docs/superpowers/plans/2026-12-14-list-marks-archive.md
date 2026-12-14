# List marks, Action needed, Archive: implementation plan

**Goal:** the Mac app list shows one mark per tool and Remove as the only row action; problems and pending tools live in Action needed; removed tools are listed in an Archive and can be added back.

**Spec:** `docs/superpowers/specs/2026-12-14-list-marks-archive-design.md` (binding). Mock: owner-approved `scenery-list-mock.html`.

## Global constraints

- Work in the worktree `scenery-worktrees/chip-style`. No commits by agents (weekday commit window); the controller commits.
- Never launch the app, never run `scenery` against the real home, no `launchctl`/`brew`. Runner tests use throwaway homes as the existing tests do.
- Stock macOS only; no new dependencies. No backwards-compat shims.
- Every user-facing string lives in `Copy.swift`, short plain sentences, no "Enable/Disable/Manage" for these actions.
- No functionality placed under a list. Colour is never the only signal.
- Runner JSON changes: regenerate fixtures with `SCENERY_UPDATE_APP_FIXTURES=1 cargo test -p scenery-cli --test app_contract`; document new commands in the repo `CLAUDE.md`.
- Gates: `apps/macos/scripts/test.sh`; `cargo fmt --all -- --check`; `cargo clippy --workspace --locked -- -D warnings`; `cargo test --workspace --lib --locked`.

## Review focus

- Add back when the name or path is taken again: refuses, changes nothing.
- Archive row whose backup folder was deleted by hand: not listed, no crash.
- A blocked tool never appears in All tools, always in Action needed.
- A failing tool is no longer turned off by Refresh, and a tool turned off earlier is still reachable (Action needed, Turn on in details).
- Teams Remove of a catalog tool while offline: removed locally, not reinstalled by the next sync.

## Tasks

1. **Runner: archive list and single restore.** `scenery local archive --json` and `scenery local restore-one <id> --json` (`crates/scenery-cli/src/local.rs`, `managed_paths/local/`). Lists `removed` / `removed_skill` rows whose backup exists; restore-one re-manages one row from its backup, refusing when the name or path is taken. Fixtures + tests + CLAUDE.md.
2. **Runner: Teams Remove for catalog skills, MCP servers, plugins.** `local remove` under a full runner routes non-own items to the per-device uninstall for their kind; mandatory and blocked items refuse. Details follow the uninstall-path research.
3. **App: marks and the All tools list.** New `RowMark` model + view (shapes per spec), Teams mapping, State column and chips removed from the list, Remove as the row action, hide rules (blocked, found-not-added, plugins off in Claude Code).
4. **App: Action needed and no automatic turn-off.** Free-mode sources (findings, copies differ), blocked rows in Teams, "Turned off earlier" rows; remove `failingIDsToTurnOff`, `acceptedFailing`, `EnableFailingSheet`; adoption report line.
5. **App: Archive view, Add back, Remove everywhere.** Sidebar row, list, empty state, Teams portal link line; notices; Remove on every removable Teams row (uses tasks 1 and 2).
6. **Whole-branch review, snapshots, VM proof.**

Tasks 1 and 3+4 run in parallel (disjoint files: `crates/` + `apps/macos/Fixtures/runner/` versus `apps/macos/Sources` + `Tests`). Task 2 after its research; task 5 after 1, 2 and 4.
