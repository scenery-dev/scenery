# Mac App Redesign Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Restyle and re-lay the Scenery Mac app (free and Teams modes) to the approved mockups: the portal's look in native Mac controls, every tool listed with typed Status and Check words, and every action reachable from the keyboard and menus.

**Architecture:** Logic stays in `SceneryKit`, as pure presenters with swift-testing tests: status and check words, row menus, column specs, window subtitles, settings panes and word diff. Views in `SceneryApp` only draw them. All lists become one AppKit `NSTableView` wrapped for SwiftUI, and the sidebar becomes an AppKit source list. Both use one row view that draws the teal selection.

**Tech Stack:** Swift 5.9, SwiftPM (no Xcode project), SwiftUI + AppKit, macOS 12 minimum, swift-testing under the Command Line Tools (`scripts/test.sh`), off-screen snapshot renderer (`scripts/snapshots.sh`).

**Spec:** `docs/superpowers/specs/2026-12-17-mac-app-redesign-design.md` (DIRECTION incl. "Rulings after the audits" and "Owner review"; both win over the rest of the spec). Read it before every task.

Supporting material, read-only and outside git (absolute paths; open the PNGs to compare):
- Audits: `/Users/shadowduck/code/scenery/context/2026-12-17-mac-app-redesign/audit/free.md`, `/Users/shadowduck/code/scenery/context/2026-12-17-mac-app-redesign/audit/paid.md` (section 3 is the Teams status table).
- Mock renders: `/Users/shadowduck/code/scenery/context/2026-12-17-mac-app-redesign/after/free/*.png`, `/Users/shadowduck/code/scenery/context/2026-12-17-mac-app-redesign/after/paid/*.png`.
- Side-by-sides with numbered change lists: `/Users/shadowduck/code/scenery/context/2026-12-17-mac-app-redesign/side-by-side/free/*.png` and `.../side-by-side/paid/*.png`.
- Mock source with the exact strings and widths: `/Users/shadowduck/code/scenery/context/2026-12-17-mac-app-redesign/kit/mocks/free.mjs`, `.../kit/mocks/paid.mjs`, tokens in `.../kit/kit.css`.

All paths below are relative to `apps/macos/` unless they start with `docs/`.

## Global Constraints

- macOS minimum stays `.macOS(.v12)` (Package.swift). No API newer than macOS 12 without an `if #available` fallback that looks the same. SwiftUI `Table`, `Form(.grouped)` and `contextMenu(forSelectionType:)` are macOS 13+ or too limited on 12, so lists use `NSTableView` (Task 4) and Settings uses its own grouped rows (Task 12).
- No new dependencies, no asset catalogs (SwiftPM here cannot compile them), no timers (`Timer`, `DispatchSourceTimer`, polling loops).
- Free mode writes and runs nothing at launch beyond today's behaviour (it reads the saved list and the inventory once, as commit 61f7376 does).
- Colours: only the Theme tokens from Task 1. Amber (`cue`) means only "waiting on you". Red (`danger`) means only Critical, Failed, Rejected, Revoked, a destructive button's text, and diff removals. Font weights: `.regular` and `.medium` only. Sizes: 11, 13, 15 (`.medium`), 22 (`.medium`). Mono 12 (11 in diffs) only for paths, commands, ids, versions.
- Hairlines are 1 pt `Theme.hairline` only under a table header, between grouped form rows, between findings/plan rows and around a diff. Nothing else gets a border, and nothing is boxed inside a box.
- Copy: sentence case; no trailing period on titles, buttons, menu items, column headers, status words or Why cells. Banned in any UI string: "Manage"/"manage"/"managing"/"managed", "Enable"/"enable"/"Disable"/"disable", "Teams feature", "Passed", "Safe", status word "On". Portal words: Installed, Local, Syncing, Waiting for IT, Held, Rejected, Revoked, Turned off, Removed, Listed only, Critical, Warning, No findings, Not checked. Every string goes through `Copy` (`Sources/SceneryKit/Copy.swift`).
- Every action stays reachable. Each must still work by mouse and by keyboard or menu at the end of the plan. This is the acceptance list (from `audit/free.md` section 1 and `audit/paid.md` section 1):
  1. Get started; My company uses Scenery (pairing / Connect to your team).
  2. Refresh (toolbar, View > Refresh ⌘R).
  3. Open a tool's page (click, Return, Tool > Open).
  4. Remove (free: at once + Undo; Teams: with its confirmation), single and multi-select (row "...", right-click, Delete, Tool menu, detail).
  5. Undo a removal.
  6. Add to Scenery…; Choose a copy…; Compare… / Remove duplicate… / Use this copy… (Teams).
  7. Turn on… (asks first).
  8. Show in Finder (each path).
  9. Open in portal (Teams).
  10. Add back from the Archive, and its Undo; the name-taken refusal.
  11. Add repository… (⇧⌘N), Refresh repository (⇧⌘R), Remove repository…, View on GitHub.
  12. Install / Install… (with findings) / Update… / Finish install / Undo install, single and several.
  13. Get the report… (Open, Show in Finder, Share).
  14. Show backups in Finder; Restore original setup….
  15. Request a demo… (lead form) and Connect to your team.
  16. Teams: Pair this Mac again…, Sign out…, Restart runner…, Run a check, Copy for support, Sync now, Open the portal, Share a tool…, Request an MCP server….
  17. Back (⌘[); Show/Hide sidebar (⌃⌘S); Settings (⌘,); Quit.
- VoiceOver: every row, dot, count and icon-only button keeps an accessibility label. A status dot is never the only carrier of meaning (the word sits beside it). Table rows announce "name, kind, status, check".
- Only `apps/macos/` and `docs/` change. Never touch `crates/` or anything else. Do not push, merge or open PRs.
- One commit per task, message `Mac app: <what changed>`, no `Co-Authored-By` or any other trailer. Never commit Monday-Friday 9am-5pm US Eastern.
- Each task ends with `scripts/test.sh` passing, `scripts/snapshots.sh /tmp/scn-snap-<task>` exiting 0, and the named PNGs opened and compared against the named mock. `SCENERY_SNAPSHOTS_ONLY=<prefix> scripts/snapshots.sh <dir>` renders only matching scenarios for a quick look; run the full set before committing.
- Existing tests that pin old behaviour (hidden tools, red badge, old words, old colours) are updated in the task that changes that behaviour, never deleted wholesale. Say in the commit body which ones changed and why.

## Review Focus

1. **Long names and paths at the 900x560 minimum window.** Names tail-truncate in the Name column, paths middle-truncate. No column overlaps another, and the "..." button never leaves the window. Pinned by `ToolColumnsTests.minimumWidthFits` (Task 4) and the `results-free-marks-*-min` snapshots.
2. **Counts that must agree after Remove, Undo, Add back and a rescan.** The sidebar All tools count, Action needed count, window subtitle and menu bar dot/count all come from one source and never disagree. Pinned by `WindowSubtitleTests.countsFollowRemoveAndUndo` (Task 3) and `MenuBarModelTests.dotFollowsActionNeeded` (Task 13).
3. **Keyboard on rows that cannot do the action.** Delete on a non-removable row (Claude Code plugin, MCP in free, Revoked in Teams) does nothing and beeps. Return opens the page. Multi-select Delete removes only the removable rows and says how many. Pinned by `RowMenuTests.deleteSkipsNonRemovable` (Task 4).
4. **Irreversible confirmations.** Return does nothing and Esc cancels; reversible ones keep Return on the action. Pinned by `ConfirmationTests.irreversibleHasNoDefault` (Task 10).
5. **Dark mode and contrast.** Every text token reaches 4.5:1 on its background, light and dark, including diff text on red/green tints. Pinned by `ThemeTests.textContrast` (Task 1) and `WordDiffTests` + `ThemeTests.diffTextContrast` (Task 10).

---

### Task 1: Theme tokens and type

Replace the old blue VectorHawk skin with the portal's tokens and type scale. Only the values and names in `Theme` change, so every view picks the new look up. Layouts stay as they are.

**Files:**
- Modify: `Sources/SceneryKit/Theme.swift` (Tokens, top-level colours, `Font`, `Metric`)
- Test: `Tests/SceneryKitTests/ThemeTests.swift`
- Modify (only if a reference breaks): views that use `Theme.Metric.borderWidth`, `buttonHeightMd/Sm`, `Theme.Font.dialogTitle/pageTitle/sectionTitle/micro`

**Interfaces:**
- Produces, as `ThemeToken`s in `Theme.Tokens` with matching `Color` statics on `Theme`. Light / dark values, copied from `/Users/shadowduck/code/scenery/context/2026-12-17-mac-app-redesign/kit/kit.css`:
  - `page` #F7F7F5 / #111418
  - `surface` #FFFFFF / #171B20 (replaces `background` and `card`)
  - `raised` #EBECEA / #22272E
  - `sidebar` #EFF0EE / #22262C
  - `hairline` #121820 α0.10 / #EEF1F4 α0.10 (replaces `border`, `borderSubtle`)
  - `text` #141820 / #EEF1F4; `textSecondary` #4A5058 / #B0B8C1 (replaces `textMuted`); `textTertiary` #626870 / #8F99A3 (replaces `textFaint`)
  - `accent` #0E6F6A / #4FC4BA; `accentText` #0D6964 / #5FCDC3; `accentTint` #DCEFED / #153537 (selection fill); `onAccent` #FFFFFF / #051413
  - `kindIcon` #1D7D77 / #4FC4BA
  - `cue` #F5A623 / #F5A623; `cueRing` #8A5200 α0.8 / clear; `cueText` #8A5200 / #F5B74F
  - `positive` #2C7A2F / #79CF5F; `danger` #C4312C / #F0666A; `idle` #9CA1A6 / #5F6873; `busy` #6D7A86 / #8A97A3
  - `fill` #121820 α0.065 / #EEF1F4 α0.11
  - `addBackground` #2C7A2F α0.09 / #79CF5F α0.10; `removeBackground` #C4312C α0.08 / #F0666A α0.10
  - `addWord` #2C7A2F α0.24 / #79CF5F α0.26; `removeWord` #C4312C α0.22 / #F0666A α0.28
- Keeps `green`, `red`, `orange`, `orangeText`, `accentDim`, `sidebarSelected` as deprecated aliases (`positive`, `danger`, `cue`, `cueText`, `accentTint`, `accentTint`) until Task 15 removes them, so this task does not touch every view.
- `Theme.Font`: `caption` 11 regular, `captionMedium` 11 medium, `body` 13 regular, `bodyMedium` 13 medium, `heading` 15 medium, `title` 22 medium, `mono` 12 monospaced, `monoSmall` 11 monospaced. Old names map onto these: `micro`→`captionMedium` (no uppercase; delete `microTracking` use); `meta`, `small`, `pill`, `buttonSm`, `buttonMd`→`body`; `note`→`caption`; `sectionTitle`, `dialogTitle`→`heading`; `pageTitle`, `stat`→`title`.
- `Theme.Metric`: `hairline` 1, `borderWidth` 1 (alias of hairline until Task 15), `rowHeight` 32, `headerHeight` 28, `sidebarRowHeight` 32, `rowRadius` 6, `groupRadius` 12, `factsWidth` 280, `detailPadding` 28, `detailTop` 12, `pageTitleTracking` 0.

- [ ] **Step 1: Write the failing tests** in `ThemeTests.swift`:
  - `portalTokens`: assert each light/dark hex above (e.g. `#expect(Theme.Tokens.accent.light == ThemeShade(0x0E6F6A))`, `#expect(Theme.Tokens.page.dark == ThemeShade(0x111418))`).
  - `textContrast`: for `text`, `textSecondary`, `textTertiary`, `accentText`, `cueText` (light only), `danger` and `positive` on `surface` and `page`, light and dark, assert a WCAG contrast ratio of 4.5 or more. Put the helper `contrastRatio(_:_:) -> Double` in the test file.
  - `fontWeightsAreRegularOrMedium`: the new `Theme.Font` statics are built only from sizes {11, 12, 13, 15, 22}. Assert through a `Theme.Font.scale` array of `(size: CGFloat, weight: Font.Weight)` that the task adds for this purpose.
  - Delete the assertions for the old blue values; keep the file's other tests.
- [ ] **Step 2:** Run `scripts/test.sh --filter ThemeTests`. Expected: FAIL (missing tokens).
- [ ] **Step 3:** Implement the tokens, fonts and metrics in `Theme.swift`. Compute `ChipTokens`/`MarkTokens` from the new tokens (`MarkTokens.online`→`positive`, `local`→`idle`, `warning`→`cue`, `critical`→`danger`, `teamsFeature`→`idle`) so old views keep drawing until Task 2 replaces them.
- [ ] **Step 4:** Run `scripts/test.sh`. Expected: all pass. Fix any other test that pinned an old colour by pointing it at the new token.
- [ ] **Step 5:** Run `scripts/snapshots.sh /tmp/scn-snap-1` and open `results-free-marks-light.png`, `results-free-marks-dark.png` and `detail-flagged-managed-dark.png`. Expected: teal instead of blue, dark page #111418 (not black), no 2 pt borders. Layout unchanged.
- [ ] **Step 6: Commit** `Mac app: portal colour tokens and type scale`.

---

### Task 2: Shared controls: status label, buttons, quiet menu button, groups

**Files:**
- Create: `Sources/SceneryApp/Style/StatusLabel.swift`, `Sources/SceneryApp/Style/QuietMoreButton.swift`, `Sources/SceneryApp/Style/FormGroup.swift`
- Create: `Sources/SceneryKit/Results/StatusWord.swift`
- Modify: `Sources/SceneryApp/Style/ScnButtonStyle.swift`, `Sources/SceneryApp/Style/CardModifier.swift`, `Sources/SceneryApp/Style/SheetChrome.swift`
- Test: `Tests/SceneryKitTests/StatusWordTests.swift`

**Interfaces:**
- Produces, in SceneryKit:
  ```swift
  public enum StatusTone: Equatable, CaseIterable { case ok, cue, bad, busy, idle, none }  // none = no dot, secondary text
  public struct StatusWord: Equatable { public let word: String; public let tone: StatusTone }
  public enum CheckWord { public static func make(_ verdict: CheckVerdict) -> StatusWord }
  ```
  `CheckWord.make`: `.fail(.critical)` → ("Critical", .bad); `.fail(.warning)` → ("Warning", .cue); `.none` → ("No findings", .none); `.notChecked` → ("Not checked", .busy). All words come from new `CopyKey`s `checkCritical`, `checkWarning`, `checkNoFindings`, `checkNotChecked`.
- Produces, in SceneryApp:
  - `StatusLabel(_ status: StatusWord)`: a 6 pt dot + word at 13 pt, 6 pt gap, sitting on the text baseline. Dot fills: ok `positive`, cue `cue` with 0.5 pt `cueRing`, bad `danger`, idle `idle`. `busy` is a hollow ring, 7 pt, 1.5 pt stroke `idle`. `none` has no dot and the word in `textSecondary`. Accessibility label is the word alone; the dot is hidden from VoiceOver.
  - `QuietMoreButton(label: String, menu: () -> [MenuEntry])`: an SF Symbol `ellipsis`, 13 pt, `textTertiary`, borderless, 22x22. Click opens an `NSMenu` under it. Accessibility label "More actions for <name>".
  - `ScnButtonStyle` cases map to native controls: `.primary` → `.borderedProminent` tinted `Theme.accent` + `.keyboardShortcut(.defaultAction)` only when the caller passes `isDefault: true`; `.secondary` → `.bordered`; `.destructive` → `.bordered` with `Theme.danger` text (never prominent, never default); `.link` → plain button in `accentText`, optional trailing `arrow.up.right` symbol for anything that leaves the app. Row buttons use `.controlSize(.small)`; header and sheet buttons `.regular`.
  - `FormGroup { rows }` and `FormRow(label:, sub:, trailing:)`: background `surface`, radius 12, rows min-height 40 with 8 pt vertical and 10 pt horizontal padding, a 1 pt `hairline` between rows, label 13, sub 11 `textSecondary`. Used by Settings (Task 12) and sheets.
- `CardModifier` stops drawing borders: it becomes a no-op padding modifier, and Task 15 deletes it.

- [ ] **Step 1:** Write `StatusWordTests`: `checkWords` asserts the four mappings above (word and tone). `noBannedCheckWords` asserts that no `CheckWord` result equals "Passed" or "Safe".
- [ ] **Step 2:** Run `scripts/test.sh --filter StatusWordTests`. Expected: FAIL.
- [ ] **Step 3:** Implement `StatusWord.swift`, the copy keys, and the three SwiftUI views. Change `ScnButtonStyle` call sites only where an old style no longer exists.
- [ ] **Step 4:** Run `scripts/test.sh`. Expected: PASS.
- [ ] **Step 5:** Add the snapshot scenario `components` (fit) to `SnapshotRenderer.swift`. It renders, in one column: StatusLabel for each tone; the buttons primary, secondary, destructive and link, regular and small; QuietMoreButton; a FormGroup with two rows. Run `SCENERY_SNAPSHOTS_ONLY=components scripts/snapshots.sh /tmp/scn-snap-2` and compare against `/Users/shadowduck/code/scenery/context/2026-12-17-mac-app-redesign/after/kit/components-light.png` and `components-dark.png`. The capsule shape may differ on older macOS (native wins); colours and sizes must match.
- [ ] **Step 6: Commit** `Mac app: status label, native button styles, quiet row menu, form groups`.

---

### Task 3: Every tool listed, with typed Status and Check (presenters only)

This task changes what All tools contains and what words each row carries. Views keep their current layout and only show the new word in place of the mark. Task 4 builds the table.

**Files:**
- Create: `Sources/SceneryKit/Results/ToolStatus.swift`
- Modify: `Sources/SceneryKit/Results/ResultsSections.swift` (`listed`, `isHidden`, counts), `Sources/SceneryKit/Results/RowPresentation.swift` (add `status: StatusWord`, `check: StatusWord`, `whereText: String`), `Sources/SceneryKit/App/AppModel+Chrome.swift` (add `windowSubtitle`)
- Modify: `Sources/SceneryApp/Shell/WindowShell.swift` (set `window.subtitle = model.windowSubtitle`)
- Test: create `Tests/SceneryKitTests/ToolStatusTests.swift`, `Tests/SceneryKitTests/WindowSubtitleTests.swift`; update `SidebarFilterTests`, `ResultsModelTests`, `RowMarkTests` where they assert hidden tools

**Interfaces:**
- Produces:
  ```swift
  public enum ToolStatus {
      public static func free(_ item: InventoryItem, notAddedYet: Bool, copiesDiffer: Bool, removedPendingUndo: Bool) -> StatusWord
      public static func teams(_ sync: ItemSync?, item: InventoryItem, removedPendingUndo: Bool) -> StatusWord
      public static func whereText(copies: [InventoryItem]) -> String   // "Shared", "Claude Code", or "2 places"
  }
  extension RowPresentation { public var status: StatusWord; public var check: StatusWord; public var whereText: String }
  extension AppModel { public var windowSubtitle: String }
  ```
- Free status table, first match wins:

  | Condition | Word | Tone |
  |---|---|---|
  | removed this session, Undo still offered | Removed | idle |
  | `kind == .mcp` (free never runs MCP) | Listed only | idle |
  | `state == .disabled` (turned off earlier) | Turned off | idle |
  | plugin with `enabled == false` (any client) | Turned off | idle |
  | skill not added yet and its copies differ | Held | cue |
  | skill not added yet (found since the last Refresh) | Not added | cue |
  | anything else (managed, protected-but-listed, Claude Code plugin) | Installed | ok |

  "Not added" is not in the mocks. It is the only new word, and the commit body must say it needs the owner's look.
- Teams table (from `audit/paid.md` section 3, without its runner-work rows):

  | `sync.state` (+ reason) | Word | Tone | In Action needed |
  |---|---|---|---|
  | synced, approved | Installed | ok | no |
  | tracked | Local | idle | no |
  | not_sent | Syncing | busy | no |
  | in_review | Waiting for IT | busy | no |
  | held (any reason) | Held | cue | yes |
  | failed + scan_rejected or secrets_detected | Held | cue | yes |
  | failed + any other reason | Syncing | busy | no |
  | rejected | Rejected | bad | no |
  | blocked | Revoked | bad | no (listed in All tools) |
  | turned_off | Turned off | idle | no |
  | Scenery-installed plugin switched off in Claude Code | Turned off | idle | no |
  | unknown / nil | empty word, tone `.none` | — | no |

- `ResultsSections.listed` stops hiding anything except `protected` items (the Anthropic official plugin) (ruling 1). Blocked, turned-off, switched-off and not-added tools are all listed, so `displayCounts` counts them.
- `windowSubtitle`:
  - All tools, free: "6 tools, scanned 2 weeks ago". Teams: "15 tools, synced 2 weeks ago".
  - Kind rows: "3 skills, scanned …", "1 MCP server, …", "2 plugins, …".
  - Action needed: "2 tools wait on you", or "1 tool waits on you", or "Nothing waits on you".
  - Archive: "1 tool" / "N tools".
  - Catalog: "8 tools, commit 0123456, downloaded Dec 2, 2026 at 9:02 AM".
  - Detail pages, Welcome and Settings: empty.
  - Relative time uses the existing scanned-at formatter. New `CopyKey`s: `subtitleTools`, `subtitleWaitOne`, `subtitleWaitMany`, `subtitleWaitNone`, `subtitleCatalog`, plus the status words above.

- [ ] **Step 1:** Write `ToolStatusTests`. One test per table row for each mode, against the fixtures in `Fixtures/runner/` (`inventory-managed.json` as `SnapshotRenderer.freeNeededInventory()` modifies it: notes copies differ, pdf-tools disabled; and `inventory-teams.json`). Also add:
  - `freeMarksListsSix`: the free-needed inventory lists exactly fetcher, notes, pdf-tools, acme-toolkit, user-off and github, with counts all 6, skills 3, mcp 1, plugins 2. The protected official plugin is excluded.
  - `teamsListsRevokedAndTurnedOff`: blocked and turned-off tools appear in All tools.
  - `whereText`: Shared, Claude Code, "2 places".
- [ ] **Step 2:** Write `WindowSubtitleTests`: `allToolsFree` expects "6 tools, scanned 2 weeks ago" with the clock fixed by the model's injected `now`. `actionNeededPlural`, `actionNeededOne`, `catalog`.
  - `countsFollowRemoveAndUndo`: after a free Remove, the row stays (status Removed), All tools count and subtitle are unchanged, and Action needed drops if the row was in it. After Undo, everything returns.
- [ ] **Step 3:** Run `scripts/test.sh --filter "ToolStatusTests|WindowSubtitleTests"`. Expected: FAIL.
- [ ] **Step 4:** Implement. In `ItemRowView` and `ActionNeededRowView`, replace the mark glyph with `StatusLabel(row.status)` and, in free mode, `StatusLabel(row.check)`. This is a stopgap until Task 4; keep the row layout. Set `window.subtitle` in `syncChrome` and drop the in-page title and subtitle header from `ResultsView` (`PageHeader` with "On this Mac").
- [ ] **Step 5:** Run `scripts/test.sh`. Update the old tests that expected hidden tools, and list them in the commit body. Expected: PASS.
- [ ] **Step 6:** Run `scripts/snapshots.sh /tmp/scn-snap-3`. Open `window-results-light.png`, `results-free-marks-light.png` and `results-teams-marks-light.png`. Expected: 6 and 15 rows, typed words, the window subtitle in the title bar, no "On this Mac" heading.
- [ ] **Step 7: Commit** `Mac app: list every tool with a typed status and check word`.

---

### Task 4: The native tool table, row menus, keyboard and the Tool menu

**Files:**
- Create: `Sources/SceneryApp/Table/ToolTable.swift` (`NSViewRepresentable` over a view-based `NSTableView` in an `NSScrollView`), `Sources/SceneryApp/Table/TableRowView.swift` (`NSTableRowView` subclass), `Sources/SceneryApp/Table/TableCells.swift`
- Create: `Sources/SceneryKit/Results/RowMenu.swift`, `Sources/SceneryKit/Results/ToolColumns.swift`
- Modify: `Sources/SceneryApp/Views/ResultsView.swift`, `Sources/SceneryApp/MainMenu.swift` (Tool menu, About), `Sources/SceneryKit/App/AppModel.swift` (`selection: Set<String>`, `performRowAction(_:ids:)`, which wraps the existing actions)
- Delete: `Sources/SceneryApp/Views/ResultsTable.swift`, `Sources/SceneryApp/Views/BulkBar.swift`, the list parts of `Sources/SceneryApp/Views/ItemRowView.swift` (keep the file only if other views still use parts of it), `Sources/SceneryApp/Style/TableChrome.swift`
- Test: `Tests/SceneryKitTests/RowMenuTests.swift`, `Tests/SceneryKitTests/ToolColumnsTests.swift`; update `RowActionTests`, `SelectionDetailTests`, `RemoveUndoTests` for selection-based Remove

**Decision: `NSTableView`, not SwiftUI `Table`.** On macOS 12, SwiftUI `Table` has no per-row context menu, no double-click/Return action and no Delete key handling. `NSTableView` gives sortable headers, multi-select (⌘/⇧-click, ⌘A), type-select, arrow keys, `menu` for right-click and `keyDown` for Return/Delete. It renders in the off-screen snapshot (`cacheDisplay` draws AppKit views).

**Interfaces:**
- Produces, in SceneryKit:
  ```swift
  public struct ColumnSpec: Equatable { public let id: String; public let title: String; public let width: CGFloat?; public let sortable: Bool }  // width nil = flexible
  public enum ToolColumns {
      public static func allTools(teamsMode: Bool, minimum: Bool, anyRemovedRow: Bool) -> [ColumnSpec]
      public static func actionNeeded(teamsMode: Bool) -> [ColumnSpec]
      public static func archive() -> [ColumnSpec]
      public static func catalog() -> [ColumnSpec]
  }
  public struct RowMenuEntry: Equatable { public let action: RowMenuAction; public let title: String; public let enabled: Bool; public let destructive: Bool; public let disabledReason: String? }
  public enum RowMenuAction: Equatable { case open, showInFinder, row(RowAction), addBack, install, undo }
  public enum RowMenu {
      public static func entries(for rows: [RowPresentation], teamsMode: Bool) -> [RowMenuEntry]  // one row or a selection
      public static func deleteKeyAction(for rows: [RowPresentation], teamsMode: Bool) -> (ids: [String], count: Int)?  // nil = beep
  }
  ```
- Column widths in points; the action column is always last and untitled:
  - Free All tools and kind lists: Name (flex, sort asc), Kind 130, Where 140, Status 150, Check 130, actions 36. With `minimum`: Kind 104, Where 100, Status 118, Check 100. With `anyRemovedRow`: actions 76 (Undo + "...").
  - Teams: Name (flex), Kind 140, Status 180, actions 36.
  - Free Action needed: Name 200, Kind 110, Why (flex), actions 170. Teams: Name (flex), Kind 110, Status 110, Why 170, actions 170.
  - Archive: Name (flex), Kind 130, Removed 160 (sort desc), actions 112.
  - Catalog: Name 150, Kind 128, Description (flex), Check 108, Status 116, actions 104.
- Table look:
  - Row height 32, header height 28, header 11 pt medium in `textSecondary`, 1 pt hairline under the header, 1 pt column separators in the header only, no grid.
  - No alternating rows (`usesAlternatingRowBackgroundColors = false`).
  - Cell text 13. Kind is `textSecondary` with no icon; Name has a 13 pt kind symbol in `kindIcon` (skill `sparkles`, MCP `server.rack`, plugin `puzzlepiece.extension`). Paths use `lineBreakMode = .byTruncatingMiddle`, names `.byTruncatingTail`.
  - `TableRowView` draws selection as `accentTint`, radius 6, inset 10 pt left and right, and joins adjacent selected rows. Emphasised and unemphasised selection look the same.
  - Each row's action column holds `QuietMoreButton` and, when the row has one, one small visible button (Undo, a fix, Add back, Install, Update…).
- Keyboard and menus:
  - Click or Return opens the first selected row's page.
  - Delete or ⌘⌫ runs `RowMenu.deleteKeyAction`: free removes at once with Undo; Teams opens the existing confirmation listing the count; nothing removable means `NSSound.beep()`.
  - ⌘A selects all.
  - Right-click shows `RowMenu.entries` for the clicked row, or for the whole selection when the clicked row is in it. The "..." button shows the same entries for its own row.
- Entry order: Open; Show in Finder; separator; the row's fix (Turn on…, Add to Scenery…, Choose a copy…, Compare…, Use this copy…, Update…, Finish install); Open in portal ↗ (Teams); separator; Remove (free) or Remove… (Teams), destructive. A row whose `actions` lack `.remove` shows "Remove" disabled, with the reason from `detailNotRemovableClaudePlugin` / `detailNotRemovableClient` as its tooltip.
- `MainMenu`:
  - New top-level "Tool" menu between View and Window. It holds the same entries for the current selection, with key equivalents: Open (none; Return in the table), Show in Finder ⌥⌘R, Remove ⌘⌫. Items are disabled when nothing is selected.
  - App menu gains "About Scenery" (`orderFrontStandardAboutPanel`).
  - Edit > Select All (⌘A) reaches the table.

- [ ] **Step 1:** Write `ToolColumnsTests`:
  - `freeAllTools` and `teamsAllTools`: exact ids and widths as listed above.
  - `minimumWidthFits`: for a 900 pt window with a 210 sidebar, the content width (900 − 210 − 16) minus the fixed widths leaves at least 160 pt for Name.
- [ ] **Step 2:** Write `RowMenuTests`:
  - `freeManagedSkill`: entries are [Open, Show in Finder, sep, Remove].
  - `claudeCodePlugin`: Remove is present, disabled, with a reason.
  - `turnedOff`: has "Turn on…".
  - `teamsHeld`: has Choose a copy…, Open in portal and "Remove…".
  - `selectionOfThree`: shows only the actions all three share, plus Remove when at least one is removable, titled "Remove 2 tools" when 2 of 3 are removable.
  - `deleteSkipsNonRemovable`: [plugin non-removable] → nil; [skill, plugin] → ids of the skill only, count 1.
- [ ] **Step 3:** Run `scripts/test.sh --filter "ToolColumnsTests|RowMenuTests"`. Expected: FAIL.
- [ ] **Step 4:** Implement `RowMenu` and `ToolColumns`, then `ToolTable`. `ToolTable` takes `columns: [ColumnSpec]`, `rows: [TableRow]` (id plus cell values), `selection: Binding<Set<String>>`, `sort: Binding<(column: String, ascending: Bool)>`, and `onOpen` / `onDelete` / `menu(for ids:)` closures. Wire it into `ResultsView` for All tools and the kind lists. The free removed row keeps status Removed, greys its text with `textTertiary`, and shows "Undo".
- [ ] **Step 5:** Run `scripts/test.sh`. Update `RowActionTests`, `SelectionDetailTests` and `RemoveUndoTests` (checkbox selection and the bulk bar become table selection). Expected: PASS.
- [ ] **Step 6:** Add snapshot scenarios:
  - `results-free-removed` with fetcher removed and Undo shown;
  - `results-free-selected` with notes and pdf-tools selected;
  - `results-free-context-menu`: draw the `NSMenu` items as a static SwiftUI list beside the table, since menus do not render off-screen.
  
  Run `scripts/snapshots.sh /tmp/scn-snap-4`. Compare:
  - `results-free-marks-light.png` with `/Users/shadowduck/code/scenery/context/2026-12-17-mac-app-redesign/after/free/all-tools-light.png`;
  - `results-free-marks-light-min.png` with `.../after/free/all-tools-min-light.png`;
  - `results-teams-marks-light.png` with `.../after/paid/all-tools-light.png`;
  - the dark variants with `all-tools-dark.png`.
  
  Rows must be 32 high, the "..." muted on every row, no stripes, and no clipping at minimum size.
- [ ] **Step 7: Commit** `Mac app: native table with selection, keyboard, row menus and a Tool menu`.

---

### Task 5: Sidebar as a native source list

**Files:**
- Create: `Sources/SceneryApp/Table/SidebarList.swift` (`NSViewRepresentable` over an `NSTableView` with `.sourceList` style and the shared `TableRowView`)
- Create: `Sources/SceneryKit/Results/SidebarItems.swift`
- Modify / replace: `Sources/SceneryApp/Views/SidebarView.swift`, `Sources/SceneryApp/Shell/WindowShell.swift` (sidebar width 240, snapshot background), `Sources/SceneryApp/Style/RowMarkView.swift` (delete badge use)
- Test: `Tests/SceneryKitTests/SidebarItemsTests.swift`; update `SettingsSidebarTests`, `SidebarFilterTests`

**Interfaces:**
- Produces:
  ```swift
  public enum SidebarItem: Equatable, Hashable { case category(SidebarCategory), sectionHeader(String), repository(id: String), addRepository, separator }
  public enum SidebarItems {
      public static func items(teamsMode: Bool, marketplaceVisible: Bool, repositories: [MarketSource]) -> [SidebarItem]
      public static func title(_ item: SidebarItem) -> String
      public static func shortRepositoryName(_ id: String) -> String   // "scenery-fixtures/market-demo" -> "market-demo"
  }
  ```
- Order (ruling 10): All tools, Action needed, Skills, MCP servers, Plugins, separator, Archive. Then, in free mode when the Marketplace is visible: section header "Marketplace", one row per repository (short name, count, tooltip with the full id), and "Add repository…" in `textTertiary` with a `plus` symbol.
- Every row is selectable with the arrow keys except headers and separators. Selecting "Add repository…" opens the add sheet and returns the selection to where it was.
- Rows are 32 high, 13 pt, with a 14 pt symbol in `accent` (All tools `square.grid.2x2`, Action needed `exclamationmark.circle`, Skills `sparkles`, MCP servers `server.rack`, Plugins `puzzlepiece.extension`, Archive `archivebox`, repository `shippingbox`). Counts are 12 pt `textSecondary`, right aligned.
- Action needed's count shows as an 8 pt amber `cue` dot plus the number, never a red badge. When the count is 0 there is no dot and no number.
- Selection is `accentTint` (shared `TableRowView`) on macOS 12. The system controlAccentColor cannot be set to teal without an asset catalog, so the row view draws it.
- Background: the split view keeps its sidebar vibrancy at runtime. When `SnapshotRenderer` is drawing, the sidebar draws an opaque `Theme.sidebar` fill, so the `window-*` shots stop rendering a black sidebar (`NSVisualEffectView` does not draw in `cacheDisplay`).
- "MCP Servers" becomes "MCP servers" (`CopyKey.sidebarMcp`).
- Repository right-click keeps View on GitHub, Refresh repository and Remove repository….

- [ ] **Step 1:** Write `SidebarItemsTests`:
  - `freeWithRepo`: exact item order with `market-demo`.
  - `teams`: no Marketplace section.
  - `shortName`.
  - `actionNeededZeroHasNoCount`.
- [ ] **Step 2:** Run `scripts/test.sh --filter SidebarItemsTests`. Expected: FAIL.
- [ ] **Step 3:** Implement. Remove the bottom `safeAreaInset` Marketplace block and the custom blue highlight.
- [ ] **Step 4:** Run `scripts/test.sh`. Expected: PASS.
- [ ] **Step 5:** Run `scripts/snapshots.sh /tmp/scn-snap-5`. Open `window-results-light.png` (the sidebar is no longer black), `results-sidebar-marketplace-light.png` and `market-catalog-light.png`. Compare the sidebar with `.../after/free/all-tools-light.png` and `.../after/free/catalog-light.png`.
- [ ] **Step 6: Commit** `Mac app: sidebar as a native source list with a Marketplace section`.

---

### Task 6: Action needed

**Files:**
- Modify: `Sources/SceneryKit/Results/ActionNeeded.swift` (row set, buttons, `why: StatusWord`), `Sources/SceneryApp/Views/ResultsView.swift` (Action needed uses `ToolTable` with `ToolColumns.actionNeeded`), `Sources/SceneryKit/App/MenuBarModel.swift` (reads the same rows, so no change in logic; verify)
- Delete: `ActionNeededRowView` from `Sources/SceneryApp/Views/ItemRowView.swift`
- Test: update `Tests/SceneryKitTests/ActionSummaryTests.swift`, `TeamsStatePresenterTests`, `ReviewFixMarksTests`; add `ActionNeededRulingTests.swift`

**Interfaces:**
- `ActionNeededButton` gains `case reviewFinding` (title "Review finding"; opens the detail page scrolled to Basic check) and `case addToScenery` (title "Add to Scenery…"; this replaces `manageEllipsis` wording). `ActionNeededRow` gains `why: StatusWord` and drops `reason` and the mark.
- The rows (ruling 4 and the owner review):
  - Free:
    - a tool with a check finding → Why = check word + ": " + the first finding's message without its trailing period and with its first letter lower-cased, e.g. "Critical finding: downloads content and pipes it to a shell or interpreter", tone by severity; button Review finding.
    - copies differ → Why "Copies differ" (cue); button Choose a copy….
    - found, not added yet → Why "Not added" (cue); button Add to Scenery….
    - Turned off and switched-off plugins are NOT rows (they are statuses).
  - Teams: only Held rows (held, or failed with scan_rejected/secrets_detected). Why per reason, cue tone, no periods: slug_collision "Copies differ"; duplicate_slug "Same name as another skill"; secrets_detected "Contains a secret"; contains_symlink/pack_refused "Links to a file elsewhere"; suspicious* "Flagged by the check"; unreadable "Can't be read"; scan_rejected "Refused by the check"; other "Held by Scenery". Buttons:
    - slug_collision → Choose a copy…;
    - duplicate of own published → Compare…;
    - every other reason → Details (no direct fix exists).
    - Rejected, Revoked and Turned off are NOT rows.
- Fix the current bug (`ActionNeeded.swift`, "Found on this Mac, not added yet." shown with a chooseCopy button): Why must always match the button.
- Empty state: centred 13 pt `textSecondary` "Nothing needs you right now", no illustration, no button.

- [ ] **Step 1:** Write `ActionNeededRulingTests`:
  - `freeNeeded`: the free-needed inventory gives exactly [fetcher Review finding, notes Choose a copy…], count 2; pdf-tools is absent.
  - `teamsMarks`: the teams-marks inventory gives exactly db-admin and notes (count 2). fetcher (rejected), old-deploy (blocked) and parked (turned off) are absent.
  - `whyMatchesButton`: for every row, a Choose a copy… button pairs with Why "Copies differ".
  - `noTrailingPeriods`.
- [ ] **Step 2:** Run `scripts/test.sh --filter ActionNeededRulingTests`. Expected: FAIL.
- [ ] **Step 3:** Implement. Draw rows in `ToolTable`: the fix button (small) plus `QuietMoreButton` in the actions column. The Why cell is `StatusLabel(why)`.
- [ ] **Step 4:** Run `scripts/test.sh`, updating the old tests that counted turned-off/blocked/rejected. Expected: PASS.
- [ ] **Step 5:** Run `scripts/snapshots.sh /tmp/scn-snap-6`. Compare `results-free-action-needed-light.png` with `.../after/free/action-needed-light.png` and `results-teams-action-needed-blocked-light.png` with `.../after/paid/action-needed-light.png`. Check that the sidebar count and the menu bar count (`MenuBarModelTests`) are both 2.
- [ ] **Step 6: Commit** `Mac app: Action needed holds only what waits on you, with the fix as the button`.

---

### Task 7: Tool detail page (free and Teams)

**Files:**
- Modify: `Sources/SceneryKit/Results/DetailPresentation.swift` (meta, actions, facts, sections), `Sources/SceneryApp/Views/ItemDetailView.swift`, `Sources/SceneryApp/Style/DetailChrome.swift`, `Sources/SceneryApp/Style/PageChrome.swift`
- Test: update `Tests/SceneryKitTests/DetailHeaderTests.swift`, `PresentationTests`; add `DetailLayoutTests.swift`

**Interfaces:**
- Produces:
  ```swift
  public struct DetailFact: Equatable { public let label: String; public let value: String; public let mono: Bool; public let status: StatusWord? }
  public struct DetailFactGroup: Equatable { public let title: String; public let facts: [DetailFact] }
  extension DetailPresentation {
      public var meta: [StatusWord]                 // kind word (tone .none, with symbol), status, check (free only)
      public var headerActions: [DetailAction]      // left to right; last may be the default
      public var factGroups: [DetailFactGroup]
      public var checkNote: String?                 // the muted line under Basic check
      public var heldReason: String?                // Teams "Why it's held"
      public var revokedLine: String?               // Teams revoked one-liner
  }
  public struct DetailAction: Equatable { public let action: RowMenuAction; public let title: String; public let role: DetailActionRole }  // .primary .secondary .destructive .link
  ```
- Layout:
  - No title in the toolbar (window title = tool name, for the Window menu).
  - Content top padding 12, side padding 28. Title 22 medium.
  - One meta row: kind (symbol in `kindIcon` + word `textSecondary`), status label, and (free) check label, 14 pt apart.
  - Header actions are top right. The main column has sections titled 15 medium, with no boxes. A 280 pt facts column sits 32 pt right of it, and moves under the main column when the content is narrower than 700 pt.
- Free fetcher (managed, critical):
  - Header: Show in Finder, then Remove (secondary; acts at once with Undo, the row's status turns Removed).
  - Basic check section, meta "1 finding": each finding shows its severity label, title 13 medium, a mono 11 "SKILL.md:5 · skill.download_and_execute" line, and "How to fix:" (medium) followed by its text. Findings are separated by hairlines.
  - `checkNote`: "The basic check looks for dangerous commands and data sent off this Mac. It can miss things. After you fix the file, Refresh checks it again."
  - Facts. This Mac: Where "Shared"; Path mono middle-truncated "~/.agents/skills/fetcher"; Scanned "Dec 2, 2026" (the whole scan's date). Scenery: Status Installed; Original "Backed up"; Check Critical.
- Free variants:
  - not added: header default "Add to Scenery…".
  - copies differ: default "Choose a copy…"; facts list each copy's path.
  - turned off: default "Turn on…" (asks first) + Remove.
  - MCP: Show in Finder only; Status Listed only.
  - Claude Code plugin not removable: no Remove; a fact "Remove" with the value from `detailNotRemovableClaudePlugin`.
- Removed from free detail pages: Share with your team, Teams feature/lock button, the footer, the "On" word, the "Scenery manages this skill…" box (ruling 11).
- Teams Held (detail-teams-held):
  - Status Held. Section "Why it's held" with one plain sentence from the reason.
  - Copies as a small table: Where 100, Path (flex, mono), no Last changed (needs runner work).
  - Header: Open in portal ↗ (link), `QuietMoreButton` (Compare…), Choose a copy… (default), or Remove duplicate… (destructive) for an own duplicate.
- Teams Revoked: Status Revoked. `revokedLine` "Your company revoked this skill. It was removed from your AI clients." Header Open in portal ↗. No Installed in, no Basic check, no facts about backups.
- Teams others: Open in portal ↗ plus the row's fix if any, and Remove… in the "..." menu.

- [ ] **Step 1:** Write `DetailLayoutTests`:
  - `freeFlaggedManaged`: meta words [Skill, Installed, Critical]; header [Show in Finder, Remove]; fact groups and values exactly as above; no action titled "Share with your team".
  - `freeMcp`: no Remove, status Listed only.
  - `teamsHeld`: header [Open in portal, more, Choose a copy…], `heldReason` non-nil.
  - `teamsRevoked`: no Installed-in group, the revoked line text.
- [ ] **Step 2:** Run `scripts/test.sh --filter DetailLayoutTests`. Expected: FAIL.
- [ ] **Step 3:** Implement the presenter, then the view. Keep the existing VoiceOver labels on paths and Show in Finder.
- [ ] **Step 4:** Run `scripts/test.sh`. Expected: PASS.
- [ ] **Step 5:** Run `scripts/snapshots.sh /tmp/scn-snap-7`. Compare:
  - `detail-flagged-managed-light/dark.png` with `.../after/free/detail-light.png` and `detail-dark.png`;
  - `detail-teams-held-light.png` with `.../after/paid/detail-held-light.png`;
  - `detail-teams-blocked-light.png` with `.../after/paid/detail-revoked-light.png`;
  - `detail-long-name-light-min.png` (no clipping).
- [ ] **Step 6: Commit** `Mac app: detail page with meta line, facts column and unboxed findings`.

---

### Task 8: Archive

**Files:**
- Modify: `Sources/SceneryKit/Results/ArchivePresentation.swift`, `Sources/SceneryApp/Views/ArchiveView.swift`
- Test: update `Tests/SceneryKitTests/ArchiveTests.swift`

**Interfaces:**
- Consumes: `ToolTable`, `ToolColumns.archive()`, `QuietMoreButton`.
- Columns: Name (kind symbol), Kind 130, Removed 160 (relative time from `removedAt`, e.g. "2 weeks ago", sorted newest first).
- Actions column 112: "Add back" (small) + "..." (Add back, Show backup in Finder).
- After Add back the row reads status "Added back" (ok) with "Undo", as today.
- Empty state: "Nothing has been removed from this Mac".
- The name-taken refusal becomes a sheet:
  - Title "<name> is already on this Mac", with the existing sentence as text and one "OK" button (default).
  - It replaces the inline notice.
- Subtitle comes from Task 3.

- [ ] **Step 1:** In `ArchiveTests` add:
  - `columns`;
  - `removedColumnIsRelative`;
  - `nameTakenIsSheet`, where the model's `presentations.current` is the refusal sheet, not a notice.
- [ ] **Step 2:** Run `scripts/test.sh --filter ArchiveTests`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `scripts/test.sh`. Expected: PASS.
- [ ] **Step 5:** Run `SCENERY_SNAPSHOTS_ONLY=archive scripts/snapshots.sh /tmp/scn-snap-8`. Compare `archive-free-light.png` with `.../after/free/archive-light.png`, and check `archive-empty`, `archive-added-back` and `archive-name-taken`.
- [ ] **Step 6: Commit** `Mac app: Archive as a table with Add back and Undo`.

---

### Task 9: Marketplace catalog and catalog detail

**Files:**
- Modify: `Sources/SceneryKit/Market/CatalogPresentation.swift`, `Sources/SceneryKit/Market/PluginCardPresentation.swift`, the views in `Sources/SceneryApp/Views/Market/` (catalog list, `CatalogDetailView.swift`, plugin card), `Sources/SceneryKit/App/AppModel+Chrome.swift` (toolbar on catalog: Refresh repository + "..." menu; drop the Marketplace landing page route, since the sidebar section replaces it)
- Test: update `Tests/SceneryKitTests/MarketModelTests.swift`, `PluginCardStateTests.swift`; add `CatalogColumnsTests.swift`

**Interfaces:**
- Produces: `CatalogRow { name, kindText, description, check: StatusWord, status: StatusWord?, button: CatalogButton? }` with `enum CatalogButton { case install, installAsk, update, undo }`.
- Catalog values (fixture `market-add.json` + the catalog scenario):

  | item state | Status | Button |
  |---|---|---|
  | installed | Installed (ok) | — or Update… when newer |
  | available, no finding | (empty) | Install |
  | available, finding | (empty) | Install… (asks) |
  | not_supported | Not supported (idle) | — |
  | name_taken | Name in use (idle) | — |
  | just installed this session | Installed | Undo |

  - Kind text: "Skill", "Plugin", or "Skill in <plugin>" for a skill inside a plugin.
  - Description: one line, tail-truncated, with the full text as its tooltip.
  - Check comes from `CheckWord` (not_checked → Not checked).
- Multi-select + Tool > Install replaces the checkboxes and "Install (N)…".
- Toolbar: Refresh repository (⇧⌘R), then a "..." pull-down (`NSMenuToolbarItem`) with View on GitHub and Remove repository….
- Marketplace plugin detail (writing):
  - Install is the header default.
  - Description as a 13 pt lead line.
  - Section "What each client gets", meta "Installs to every AI client on this Mac". Two columns: "Client and what it gets" (client 13 + gets 13 `textSecondary`, 170 pt) and "What changes" (bulleted lines, mono for commands and paths), hairlines between rows.
  - All clients that are not on this Mac fold into one closing line: "Not on this Mac: Cursor, Gemini CLI, Antigravity, VS Code, Windsurf, pi".
  - "Skills in this plugin" as a plain list with status labels.
  - Basic check: "No findings" plus the muted check note.
  - Facts: Source (Owner, Repository, Commit mono); Contains (Commands, Agents, Skills, Hooks, MCP servers with names).
  - The card's hooks/config/error/loading/results states keep their content as rows of the same table, or as kit-style banners for errors.

- [ ] **Step 1:** Write `CatalogColumnsTests`:
  - `marketDemoRows`: the eight rows' kind text, status and button exactly as in `/Users/shadowduck/code/scenery/context/2026-12-17-mac-app-redesign/after/free/catalog-light.png`.
  - `pluginPlanFoldsAbsentClients`: six absent clients give one line in that order.
- [ ] **Step 2:** Run `scripts/test.sh --filter CatalogColumnsTests`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `scripts/test.sh`. Expected: PASS.
- [ ] **Step 5:** Run `SCENERY_SNAPSHOTS_ONLY=market scripts/snapshots.sh /tmp/scn-snap-9`. Compare `market-catalog-light.png` with `.../after/free/catalog-light.png` and `market-detail-plugin-card-light.png` with `.../after/free/market-detail-light.png`. Check `-truncated`, `-install-undo`, `-empty` and every `market-detail-plugin-card-*`: nothing clipped, and no state lost.
- [ ] **Step 6: Commit** `Mac app: catalog table and plugin page with a per-client plan`.

---

### Task 10: Sheets: one copy chooser with a red/green diff, honest defaults

**Files:**
- Create: `Sources/SceneryKit/Results/WordDiff.swift`, `Sources/SceneryApp/Views/CopyChoiceSheet.swift`
- Modify: `Sources/SceneryApp/Views/SplitCompareView.swift` (colours, gutter signs, word tint), `Sources/SceneryApp/Views/ConfirmationSheet.swift`, `Sources/SceneryKit/App/Confirmation.swift` (`isIrreversible`), `Sources/SceneryApp/Style/SheetChrome.swift`, `Sources/SceneryApp/Views/LeadFormView.swift`, `PairAgainSheet.swift`, `ReportSavedView.swift` (frame only)
- Delete: `Sources/SceneryApp/Views/ChooseCopySheet.swift`, `ConflictSheet.swift`, `CompareSheet.swift` (merged into `CopyChoiceSheet`), `UpgradeSheet.swift` (ruling 11)
- Test: `Tests/SceneryKitTests/WordDiffTests.swift`, `ConfirmationTests.swift`; update `ChooseCopyTests`, `DuplicateFlowTests`, `SplitDiffTests`, `CopyDiffTests`, `ThemeTests` (`diffTextContrast`)

**Interfaces:**
- Produces:
  ```swift
  public enum WordDiff {
      /// Character ranges (in UTF-16 offsets) of the words that differ between two lines; equal prefix and suffix words excluded.
      public static func changed(old: String, new: String) -> (old: [Range<Int>], new: [Range<Int>])
  }
  extension Confirmation { public var isIrreversible: Bool }
  ```
- Irreversible (no default button; Return does nothing; Esc cancels; action drawn as a red-text bordered button): restore original setup, Teams Remove…, Remove duplicate…, Use this copy…, Remove repository…, Sign out…, Remove a Marketplace plugin….
- Reversible (action is the default): Turn on…, Restart runner…, Update…, and any other confirmation the model offers today. Cancel always sits left of the action, and the default is trailing.
- Install with findings:
  - Title "Install <name> anyway?" with the text "The basic check found this. It can miss things, and a finding is not proof of harm."
  - The findings are listed as in the detail page.
  - Buttons: "Install anyway" (secondary), then "Cancel" (default, trailing).
- `CopyChoiceSheet` (free choose-a-copy, Teams choose-a-copy and Teams Compare are one sheet):
  - Width 620. Title "Choose the copy of <name> to keep".
  - Text "The two copies differ. Scenery keeps the one you choose and backs up the other. Nothing is merged."
  - One radio row per copy, side by side when two, stacked when three or more. Each shows the client title (13 medium), path (mono 11, middle-truncated) with a Show in Finder icon button, and the check label. The selected copy is tinted `accentTint`.
  - Then a file list (only when more than one file differs) and a split diff.
  - Buttons: Cancel, then "Keep <client> copy" (default). Teams Compare instead shows Remove duplicate… (destructive) or Use this copy… per `DuplicateCopies`, with "Done" as the default.
- Diff colours (owner review): a line in the left copy that the right lacks gets `removeBackground` and a "−" in `danger` in a 14 pt gutter. A line in the right copy that the left lacks gets `addBackground` and a "+" in `positive`. Within a changed pair, `WordDiff` ranges get `removeWord`/`addWord`. Text stays `text` (contrast 4.5:1 on the tints). Line numbers in `textTertiary`. The same colours apply to any unified diff left in the app.
- Sheet frame:
  - Title 15 medium, sentence case, no period. Body 13. 20 pt padding.
  - No bold sentence titles.
  - The upgrade sheet and its callers (Share with your team in free, the MCP Teams-feature button) are removed. Settings > Scenery for Teams (Task 12) holds Connect and Request a demo….

- [ ] **Step 1:** Write `WordDiffTests`:
  - `changedWord`: "The Claude Code copy of notes." vs "The shared copy of notes." gives old ranges covering "Claude Code" and new covering "shared".
  - `identical` → empty.
  - `allDifferent` → whole lines.
- [ ] **Step 2:** Write `ConfirmationTests`:
  - `irreversibleHasNoDefault`: each listed irreversible kind has `isIrreversible == true`.
  - `turnOnIsReversible`.
  - `installWithFindingsDefaultsToCancel`.
- [ ] **Step 3:** Add `ThemeTests.diffTextContrast`: `text` on `addBackground` and `removeBackground` composited over `surface` is ≥ 4.5:1, light and dark.
- [ ] **Step 4:** Run `scripts/test.sh --filter "WordDiffTests|ConfirmationTests|ThemeTests"`. Expected: FAIL.
- [ ] **Step 5:** Implement. In `ConfirmationSheet`, an irreversible confirmation gives neither button `.keyboardShortcut(.defaultAction)` and keeps Cancel's `.cancelAction`. Fix the drawing bug from paid F8: the filled button must never be one that Return does not trigger.
- [ ] **Step 6:** Run `scripts/test.sh`, updating the choose-copy and duplicate tests to the merged sheet. Expected: PASS.
- [ ] **Step 7:** Run `SCENERY_SNAPSHOTS_ONLY=sheet scripts/snapshots.sh /tmp/scn-snap-10`. Compare:
  - `sheet-conflict-diff-light.png` with `.../after/free/sheet-choose-copy-light.png` (red/green with − and + signs);
  - `sheet-choose-copy-diff-light.png` with `.../after/paid/sheet-choose-copy-light.png`;
  - `sheet-install-findings-light.png` with `.../after/free/sheet-install-findings-light.png`;
  - `sheet-confirm-restore-light.png` with `.../after/free/sheet-restore-light.png` (no filled button);
  - `sheet-use-copy-confirm-light.png` with `.../after/paid/sheet-use-copy-light.png`.
  
  Check that the dark variants keep readable text on the tints.
- [ ] **Step 8: Commit** `Mac app: one copy chooser with a red and green diff, no default on what cannot be undone`.

---

### Task 11: Welcome, text only

**Files:**
- Modify: `Sources/SceneryApp/Views/WelcomeView.swift`, `Sources/SceneryApp/Shell/WindowShell.swift` (window size while the route is `.welcome`), `Sources/SceneryKit/App/AppModel+Chrome.swift` (`preferredContentSize`)
- Test: add `WelcomeLayoutTests.swift`; update `LaunchRouterTests` if it pins the title copy

**Interfaces:**
- Produces: `extension AppModel { public var preferredContentSize: CGSize? }`. The value is (600, 380) on `.welcome` and nil elsewhere, so the shell restores its saved/default 1100x680 frame and 900x560 minimum.
- Layout:
  - A left-aligned block with padding 64 top, 48 sides, 36 bottom, and 16 pt gaps.
  - "Scenery" as 15 medium `accentText` plain text (no image, no mark, no `BrandMark`).
  - Headline "Take charge of the AI tools on this Mac" 22 medium, no period.
  - Three lines, each a 14 pt symbol in `accent` and 13 `textSecondary`:
    - `magnifyingglass` "Scenery scans this Mac for skills, plugins and MCP servers. The scan runs here and nothing is sent."
    - `archivebox` "It looks after the skills it finds and backs up the originals, so you can always put them back."
    - `exclamationmark.circle` "Anything that fails the basic check waits for you in Action needed. MCP servers are listed only."
  - Buttons: "Get started" (default, Return) and a link button "My company uses Scenery", which opens the Connect to your team page (today's Enable sync route).
  - Last line, 11 `textSecondary`: "Scenery for Teams adds IT review and sync across your team." followed by a "Learn more" link (the existing Teams link).
- No dead band: the window height is set to the block's fitting height, 380 for these strings.
- Risk: resizing the main window between routes may fight `NSWindow` frame autosave or full screen. If the window is full screen or the user has resized it, centre the block in the larger window instead of resizing.

- [ ] **Step 1:** Write `WelcomeLayoutTests`:
  - `strings`: each Copy key returns the exact text above, with no "Manage"/"managing".
  - `preferredSize` is (600, 380) on welcome and nil on results.
- [ ] **Step 2:** Run `scripts/test.sh --filter WelcomeLayoutTests`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `scripts/test.sh`. Expected: PASS.
- [ ] **Step 5:** Draw the `welcome` scenario at its preferred size (add `size: CGSize(width: 600, height: 380)` to the scenario), then run `SCENERY_SNAPSHOTS_ONLY=welcome scripts/snapshots.sh /tmp/scn-snap-11`. Compare `welcome-light.png` with `/Users/shadowduck/code/scenery/context/2026-12-17-mac-app-redesign/after/free/welcome-light.png`.
- [ ] **Step 6: Commit** `Mac app: text-only welcome in a window sized to it`.

---

### Task 12: Settings as toolbar panes (free and Teams)

**Files:**
- Modify: `Sources/SceneryApp/Shell/SettingsWindow.swift` (`NSTabViewController` with `tabStyle = .toolbar`, 600 wide, one tab per pane, window title = pane name, height = pane's fitting height)
- Create: `Sources/SceneryKit/App/SettingsPanes.swift`, `Sources/SceneryApp/Views/Settings/GeneralPane.swift`, `TeamsOfferPane.swift`, `AccountPane.swift`, `RunnerPane.swift`
- Modify: `Sources/SceneryApp/Views/SettingsView.swift` (split into the panes, then delete), `Sources/SceneryApp/Views/RunnerSectionView.swift`, `Sources/SceneryApp/Views/StatusView.swift` + `EnableSyncView.swift` (Teams: Status page facts move to Account; drop the `.status` route and toolbar item)
- Test: `Tests/SceneryKitTests/SettingsPanesTests.swift`; update `SettingsSidebarTests`, `RunnerSectionTests`, `HandoverTests` where they pin the old layout

**Interfaces:**
- Produces:
  ```swift
  public enum SettingsPane: String, CaseIterable { case general, teamsOffer, account, runner }
  public enum SettingsPanes {
      public static func panes(teamsMode: Bool) -> [SettingsPane]   // free: [.general, .teamsOffer]; Teams: [.general, .account, .runner]
      public static func title(_ pane: SettingsPane) -> String       // "General", "Scenery for Teams", "Account", "Runner"
      public static func symbol(_ pane: SettingsPane) -> String      // gearshape, person.2, person.crop.circle, terminal
  }
  ```
- General (both modes). Group "This Mac":
  - Report: sub "One page of what the basic check found on this Mac", button "Get the report…".
  - Backups: sub = path, mono, middle-truncated; button "Show in Finder".
  - Original setup: sub "Puts every skill and plugin back where it was"; destructive button "Restore original setup…", irreversible per Task 10.

  Group "About": App version, Scanner version, both mono values.
- Scenery for Teams (free). Group "Your team":
  - "Connect to your team": sub "Sync across your team, IT review, a gateway for MCP servers and runner controls"; button "Connect…", the default (prominent). It opens the Connect page that used to be "Enable sync".
  - "Demo": sub "A walkthrough of Teams for your company"; button "Request a demo…".

  The locked "Runner status and controls" row is removed.
- Account (Teams; `/Users/shadowduck/code/scenery/context/2026-12-17-mac-app-redesign/after/paid/settings-account-light.png`):
  - The sign-in state row. When signed out by IT it reads "Signed out by IT" with sub "IT signed this Mac out of Scenery. Pair it again to keep syncing." and the default button "Pair this Mac again…". When the sign-in ended, the row shows "Sign in again…".
  - Account email; Server (mono); "Open the portal ↗" link.
  - A separate group: "Sign out of Scenery on this Mac", sub "Your skills stay where they are", button "Sign out…" (irreversible).
- Runner (Teams; `.../after/paid/settings-runner-light.png`):
  - Status, Last sync, Version (mono), Installed by, Tools with errors, and "Restart the runner" with sub "Takes a few seconds" and button "Restart runner…".
  - Then "Checks": only the failing and warning lines, each with its status label, then "N more warnings and M checks passed" with a small "Show all" button.
  - "Copy for support".
  - The Homebrew case keeps its explanation instead of Restart.
- Rows use `FormGroup`/`FormRow` from Task 2. The window background is `page`. Panes switch with ⌘1…⌘3 (NSTabViewController default).

- [ ] **Step 1:** Write `SettingsPanesTests`:
  - `freePanes`: [.general, .teamsOffer] with titles "General" and "Scenery for Teams".
  - `teamsPanes`.
  - `noLockedRow`: there is no Copy key "settingsRunnerLocked" in use.
  - `connectWording`: the button reads "Connect…" and no string contains "Enable".
- [ ] **Step 2:** Run `scripts/test.sh --filter SettingsPanesTests`. Expected: FAIL.
- [ ] **Step 3:** Implement. Keep every action from today's Settings reachable and list them in the commit body.
- [ ] **Step 4:** Run `scripts/test.sh`. Expected: PASS.
- [ ] **Step 5:** Update the Settings snapshot scenarios: one per pane, at the pane's fitting size (`settings-free-general`, `settings-free-teams`, `settings-paid-account`, `settings-paid-runner`, and `window-settings-*`). Run `SCENERY_SNAPSHOTS_ONLY=settings scripts/snapshots.sh /tmp/scn-snap-12`, then compare with `.../after/free/settings-general-light.png`, `settings-teams-light.png`, `.../after/paid/settings-account-light.png` and `settings-runner-light.png`.
- [ ] **Step 6: Commit** `Mac app: Settings as toolbar panes`.

---

### Task 13: Teams specifics: Portal toolbar menu, Sync now, menu bar item

**Files:**
- Modify: `Sources/SceneryKit/App/AppModel+Chrome.swift` (`ToolbarAction`: remove `shareWithTeam`, `requestMcp`, `status`; add `portalMenu`), `Sources/SceneryApp/Shell/WindowShell.swift` (`NSMenuToolbarItem` "Portal"), `Sources/SceneryApp/MainMenu.swift` (Scenery > Sync now, Teams only), `Sources/SceneryKit/App/MenuBarModel.swift`, `Sources/SceneryApp/Shell/MenuBarController.swift`, `Sources/SceneryApp/Shell/MenuBarIcon.swift`
- Test: update `Tests/SceneryKitTests/MenuBarModelTests.swift`; add `PortalMenuTests.swift`

**Interfaces:**
- `ToolbarAction.portalMenu` is shown on Teams lists. Its menu items are links out: "Open My tools", "Share a tool…", "Request an MCP server…", each with an `arrow.up.right` symbol. Toolbar order: Refresh, Portal, search.
- Free lists: Refresh and search only.
- Search: an `NSSearchToolbarItem` (macOS 11+) that filters the current table by name. Filtering is a pure `ResultsSections.filter(_ rows:, query:)` in SceneryKit.
- `MenuBarModel.entries` (Teams):
  - "Synced 2 weeks ago" (disabled), separator.
  - "Action needed: 2", then up to 5 tool lines "<name>" with the status word as the key-equivalent-side text (e.g. "db-admin  Held"), each opening that tool's page; separator.
  - "Sync now", "Open Scenery" ⌘O, "Open the portal", separator, "Quit Scenery" ⌘Q.
- Free keeps its current menu with the same count rule.
- `MenuBarModel.showsDot: Bool` = `ActionNeeded.rows(...).count > 0 || signIn.needsSignInAgain || signIn.needsPairAgain`. It is the same number as the sidebar, never the runner's own attention list.
- The icon stays a template image (`isTemplate = true`) with the dot drawn in the template (ruling 8).

- [ ] **Step 1:** In `MenuBarModelTests` add:
  - `dotFollowsActionNeeded`: the teams-marks inventory gives `showsDot` true, "Action needed: 2" and the lines [db-admin Held, notes Held]. After the held rows are resolved in the fixture, `showsDot` is false.
  - `iconIsTemplate`: a `MenuBarIcon` image's `isTemplate`. The icon is in SceneryApp, so assert it through a SceneryKit flag `MenuBarModel.iconIsTemplate`.
- [ ] **Step 2:** Write `PortalMenuTests`:
  - `teamsToolbar` is [.refresh, .portalMenu];
  - `freeToolbar` is [.refresh];
  - `portalItems` has the three titles above;
  - `searchFiltersByName`.
- [ ] **Step 3:** Run `scripts/test.sh --filter "MenuBarModelTests|PortalMenuTests"`. Expected: FAIL.
- [ ] **Step 4:** Implement. Remove the Status page route and its toolbar item. Its facts went to Account in Task 12.
- [ ] **Step 5:** Run `scripts/test.sh`. Expected: PASS.
- [ ] **Step 6:** Run `scripts/snapshots.sh /tmp/scn-snap-13`. Open `window-results-teams-light.png` (toolbar: Refresh, Portal, search; no text items) and the menu bar scenario, then compare with `.../after/paid/menubar-light.png`.
- [ ] **Step 7: Commit** `Mac app: Portal menu in the toolbar, Sync now, menu bar count from Action needed`.

---

### Task 14: Copy pass

**Files:**
- Modify: `Sources/SceneryKit/Copy.swift` (values only, plus removal of keys no longer used)
- Test: `Tests/SceneryKitTests/CopyTests.swift`

**Interfaces:**
- No new API. Every `CopyKey` value obeys the Global Constraints copy rules. Known fixes, where the earlier tasks have not already made them:
  - "MCP Servers" → "MCP servers".
  - Welcome title period removed.
  - "Enable sync with Scenery" → "Connect to your team".
  - "…part of Scenery for teams" → "Scenery for Teams".
  - "On" status removed.
  - "takes over managing" → "looks after".
  - `leadSmallPrint` drops "the totals above".
  - `actionWhy*` periods removed.
  - "Not approved by IT" → "Rejected".
  - "Blocked by your company" → "Revoked".
  - "Couldn't sync" → "Held" or "Syncing" per Task 3.
  - The Remove duplicate confirmation no longer points to Restore original setup as the way back.

- [ ] **Step 1:** Add tests to `CopyTests`:
  - `bannedWords`: for every `CopyKey.allCases`, the text contains none of "Manage", "manage", "Enable", "enable", "Disable", "disable", "Teams feature", "Passed", "Safe" as whole words. An explicit allowlist covers keys that quote the runner or a path; it is commented and has at most 3 entries.
  - `noTrailingPeriodOnShortLabels`: keys whose name starts with `menu`, `column`, `sidebar`, `status`, `check`, `action`, `button`, `subtitle`, or ends in `Title`, never end in ".".
  - `sentenceCaseTitles`: in those keys, a word after the first is capitalised only if it is in the allowlist [Scenery, Teams, MCP, Claude, Code, Codex, Cursor, GitHub, Finder, IT, Mac, AI, VS, Gemini, CLI, Windsurf, Antigravity].
- [ ] **Step 2:** Run `scripts/test.sh --filter CopyTests`. Expected: FAIL, listing the offending keys.
- [ ] **Step 3:** Fix each value. Delete keys no view uses (`grep -rn "\.keyName" Sources` returns nothing).
- [ ] **Step 4:** Run `scripts/test.sh`. Expected: PASS.
- [ ] **Step 5:** Run `scripts/snapshots.sh /tmp/scn-snap-14` and look through every PNG for a capital letter mid-title or a trailing period on a title.
- [ ] **Step 6: Commit** `Mac app: copy pass for the portal vocabulary`.

---

### Task 15: Cleanup, README and snapshot scenarios

**Files:**
- Delete: `Sources/SceneryApp/Style/ChipView.swift`, `CardModifier.swift`, `RowMarkView.swift`, `BrandMark.swift` + `BrandMarkData.swift` (if unused after Task 11), `Theme.ChipTokens`, `Theme.MarkTokens`, the deprecated colour aliases from Task 1, and `RowMark` if no presenter uses it (keep it if `MenuBarModel` or tests still need it; then rename nothing)
- Modify: `README.md` (section "How the app behaves"), `Sources/SceneryApp/Snapshot/SnapshotRenderer.swift`
- Test: the whole suite

**Interfaces:**
- README "How the app behaves" states, in a few lines each:
  - All tools lists every tool, with its Status and (free) Check words; the free and Teams tables.
  - Action needed holds only what waits on you, and its button is the fix.
  - Remove: free acts at once with Undo; Teams asks first.
  - Every row action is in the "...", right-click, the Tool menu and Delete.
  - Irreversible confirmations have no default button.
  - Settings panes per mode.
  - The menu bar dot equals the Action needed count.
  - Welcome is text only, waiting for the owner's logo.
- Snapshot cleanup:
  - Delete scenarios whose state no longer exists: `sheet-upgrade`, `status-*` as a main-window page, `results-sidebar-marketplace` (now part of every free list), and the separate Marketplace landing (`marketplace-linked`/`-empty`, now the sidebar section).
  - Rename `sheet-conflict*`/`sheet-choose-copy*`/`sheet-compare*` to `sheet-copy-choice-*`.
  - Every remaining scenario still renders light, dark and min, and the `window-*` shots now show the sidebar.

- [ ] **Step 1:** Run `grep -rn "ChipView\|RowMarkView\|CardModifier\|MarkTokens\|ChipTokens\|BrandMark" Sources Tests`. Expected: only the files being deleted.
- [ ] **Step 2:** Delete them and fix what breaks.
- [ ] **Step 3:** Run `scripts/test.sh`. Expected: PASS.
- [ ] **Step 4:** Run `scripts/snapshots.sh /tmp/scn-snap-15`. Expected: exit 0. Then walk the acceptance list in Global Constraints. For each capability, name the snapshot or menu that shows it in the commit body, and any capability without one fails the task.
- [ ] **Step 5:** Write the README section.
- [ ] **Step 6: Commit** `Mac app: remove the old chip and mark styles, describe the redesign in the README`.

---

## Not in this plan

- Portal-only statuses: Needs sign-in, Update available, Install failed, Edited, local only, a Waiting for IT for edits and shares, Archived. These need a per-item status from the runner, a backend endpoint scoped to the device, and runner work.
- Teams Remove with Undo. It needs `local reinstall <id>` in the runner; until then Teams Remove keeps its confirmation.
- Remove duplicate with Undo through the Archive. It needs `sync choose` backups listed by `local archive`.
- Last-changed dates for each copy in choose-a-copy, and a scan time for each tool (the runner reports only the whole scan's time).
- Descriptions for tools that are not from a Marketplace (runner work).
- A reason on `turned_off` (by the user or by the check), and telling a passing `failed` from a final one (runner work).
- Retention wording in the Archive ("kept for 30 days").
- The owner's simplified 2-3 colour logo. Welcome and About use the plain text "Scenery" until it exists.
- A Settings toggle for showing the menu bar item. It was proposed in `audit/paid.md` F9 but never drawn or approved.
- Option B, the dark wings sidebar (rejected; Option A shipped).
- A Help menu with content (no help URL exists).
- The amber menu bar dot. It stays a template image (ruling 8).
