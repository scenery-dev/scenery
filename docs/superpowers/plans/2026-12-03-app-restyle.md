# Mac App Restyle Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development to implement this plan task-by-task.

**Goal:** Make the free Mac app (`apps/macos`) look and lay out like the Scenery web portal while behaving as a native macOS app per Apple's Human Interface Guidelines.

**Architecture:** All tokens and reusable styles live in `SceneryKit/Theme.swift` and new files under `Sources/SceneryApp/Style/`. Views are restyled in place; no behaviour, routing or copy changes. A small off-screen snapshot tool renders every screen to PNG in light and dark so the look can be reviewed without screen access.

**Tech Stack:** Swift Package, SwiftUI in an AppKit `NSWindow`, macOS 12 floor, Command Line Tools only (no Xcode), no third-party packages, swift-testing via `apps/macos/scripts/test.sh`.

**Spec:** this document (design approved by the owner in conversation on 2026-12-03: "match the web app" + "follow Apple's developer guidelines for native apps"). Portal source of truth: `scenery-backend/frontend/src/main.css` and `components/ui/*`.

## Global Constraints

- No behaviour, routing, or wording changes. `Copy` stays the only source of strings; new strings (sidebar labels, column headers, menu items, accessibility labels) are added to `Copy` and must never use "safe", "clean" or "secure".
- No third-party packages, no bundled fonts, no network. The app links only macOS system libraries. Launching must still write no files (`scripts/smoke-app-vm.sh` must pass unchanged).
- macOS 12 floor: no API newer than macOS 12 without an `if #available` fallback.
- Existing 327 app tests keep passing (`apps/macos/scripts/test.sh`). `scripts/test_build_app.sh` keeps passing.
- All confirmations remain sheets routed through `PresentationCoordinator` / `PresentationHost`; Cancel stays the default button; Escape cancels; Return never confirms a destructive action.
- Where the portal and Apple's guidelines disagree, Apple's guidelines win on behaviour and structure; the portal wins on colour, shape and density. Specific rulings:
  - **Font:** system font (SF Pro) with the portal's sizes and weights; SF Mono only for paths, hashes and ids. No Inter.
  - **Top bar:** the native title bar / unified toolbar, not a drawn 60px bar. Brand mark (22×22 accent square, radius 3, white bold "S") + "SCENERY" wordmark (16pt, heavy, tracking -0.3) at the leading edge after the traffic lights; Status / Enable sync as trailing toolbar buttons. Window stays draggable by the bar; standard traffic lights; standard full-screen and resize.
  - **Sidebar:** a native sidebar (source-list behaviour: single selection, arrow-key navigation, VoiceOver, collapsible with View ▸ Show/Hide Sidebar ⌃⌘S) 248pt wide, min 200. Rows: All, Skills, Plugins, MCP Servers, each with an SF Symbol and a trailing count. Selected row uses accent-dim fill + accent text, weight 600. Not the portal's boxed sub-menus.
  - **Icons:** SF Symbols only.
  - **Controls:** custom `ButtonStyle`s must keep keyboard focus rings, default/cancel key equivalents, pressed and disabled (opacity 0.5) states, and a minimum 28pt control height (36pt for the primary size).
  - **Appearance:** follows the system light/dark setting (remove the forced `.darkAqua` / `.preferredColorScheme(.dark)`). Honour Increase Contrast (borders switch to the text-muted colour) and Reduce Motion (no animated transitions).
  - **Menus:** every toolbar action also exists in the menu bar with a shortcut: View ▸ Scan Again ⌘R, View ▸ Show/Hide Sidebar ⌃⌘S.

## Tokens (exact values, light / dark)

| Token | Light | Dark |
|---|---|---|
| background | #ffffff | #000000 |
| chrome (sidebar, bars) | #fafafa | #0a0a0a |
| card | #ffffff | #111111 |
| border | #e5e7eb | #222222 |
| borderSubtle | black @ .04 | white @ .06 |
| accent | #2563eb | #0070f3 |
| accentDim | accent @ .08 | accent @ .12 |
| accentWash | accent @ .04 | accent @ .04 |
| green / greenDim | #059669 / @ .10 | #50e3c2 / @ .12 |
| red / redDim | #dc2626 / @ .10 | #ff4444 / @ .12 |
| orange / orangeDim | #d97706 / @ .10 | #f5a623 / @ .12 |
| text | #0f172a | #fafafa |
| textMuted | #475569 | #aaaaaa |
| textFaint | #94a3b8 | #777777 |
| textOnAccent | #ffffff | #ffffff |
| theadBackground | #f8fafc | #0a0a0a @ .5 |
| sectionHeaderBackground | #f1f5f9 | #1a1a1a |

Sizes: micro 12 (semibold, uppercase, tracking 0.7), meta 13, small 14, body 15, sectionTitle 18 bold, dialogTitle 20 heavy, pageTitle 28 regular (tracking -0.5), stat 24 semibold.
Radii: chip 3, control 4, input 6, card 8. Borders: card/table/input/sheet 2pt; inner dividers 1pt; chip 1pt.
Spacing: page padding 32; cell padding 10 v / 16 h; card padding 16 v / 18 h; gaps 8 / 12 / 16; header bottom margin 24.

Buttons (`ScnButtonStyle(variant:size:)`): md = 14pt semibold, min height 36, padding 7/16; sm = 13pt semibold, min height 30, padding 4/12; radius 4, 1pt border.
- primary: accent fill, accent border, textOnAccent. secondary: clear, border, text; hover → accent border + accent text. danger: clear, red border, red text; hover → redDim fill. ghost: clear, no border, textMuted; hover → accentWash + text.
- row outline (`.outline(Color)`): 13pt semibold, padding 5/12, 2pt border and text in the given colour.

Chip (`ChipView(text:tone:)`): 12pt semibold uppercase, tracking 0.7, padding 1/7, radius 3, 1pt border in the tone colour, tone-dim fill. Tones: green, orange, red, blue (accent), gray (textMuted on borderSubtle).
Tone mapping from existing `CheckTone` / row state: critical → red; warning/flagged → orange; ok/no findings → gray (never green: we do not claim a tool is fine); managed → blue; off/disabled → gray; conflict → orange; "Teams feature" → blue chip that stays a button.

## Review Focus

- Dark and light both legible: every text/background pair in the token table used as specified (no leftover `Theme.card` on white, no hard-coded colours).
- Keyboard: Tab reaches every control; Return/Escape behaviour in every sheet unchanged; sidebar arrow keys work.
- Narrow window (min size) and long names/paths: rows truncate (paths middle-truncated), nothing overlaps, action buttons never clip.
- Empty states: zero items in a sidebar category shows the portal-style empty card, not a blank table.
- VoiceOver: chips, brand mark, icon-only buttons and sidebar counts have labels from `Copy`.

---

### Task 1: Tokens, reusable styles, snapshot tool

**Files:**
- Modify: `apps/macos/Sources/SceneryKit/Theme.swift` (replace the token set; dynamic light/dark colours via `NSColor(name:dynamicProvider:)`; keep it `public`)
- Create: `apps/macos/Sources/SceneryApp/Style/ScnButtonStyle.swift`, `ChipView.swift`, `CardModifier.swift` (`.scnCard(padding:)`, `.scnNotice(tone:)`), `ScnTextFieldStyle.swift`, `TableChrome.swift` (header cell text style, row divider)
- Create: `apps/macos/Sources/SceneryApp/Snapshot/SnapshotRenderer.swift` + a hidden launch argument `--render-snapshots <dir>` handled before the window is created: renders each screen and sheet with fixture models, off-screen (`NSHostingView` → `bitmapImageRepForCachingDisplay`), in light and dark, at 1000×640 and at the minimum size, writes `<screen>-<light|dark>[-min].png`, exits 0. Must not run unless the argument is present and must not be reachable from the UI.
- Create: `apps/macos/scripts/snapshots.sh` (builds, runs the renderer into a given directory)
- Test: `apps/macos/Tests/SceneryKitTests/ThemeTests.swift` — token hex values for light and dark match the table above exactly; tone mapping function (`ChipTone(for:)`, placed in SceneryKit) maps every `CheckTone` and row state as specified, and nothing maps to green.

**Interfaces — Produces:** `Theme.<token>` colours named as in the table; `Theme.Font.{micro,meta,small,body,sectionTitle,dialogTitle,pageTitle,stat,mono}`; `Theme.Metric.*`; `ScnButtonStyle(_ variant: .primary|.secondary|.danger|.ghost|.outline(Color), size: .md|.sm)`; `ChipView(text:tone:)`; `ChipTone`; `View.scnCard(padding:)`; `View.scnNotice(tone:)`; `ScnTextFieldStyle`.

Old token names are removed, not aliased; update existing call sites minimally so the package builds (full restyle of each view comes later). Remove the forced dark appearance in `SceneryApp.swift`. Steps: failing ThemeTests → implement → `scripts/test.sh` green → `scripts/snapshots.sh <dir>` produces PNGs → commit.

### Task 2: Window shell — toolbar, sidebar, menus

**Files:**
- Modify: `apps/macos/Sources/SceneryApp/SceneryApp.swift` (window: unified toolbar with brand item + trailing Status / Enable sync items; min size 900×560 set on the `NSWindow`; default 1100×680), `MainMenu.swift` (View menu), `Views/RootView.swift` (split layout: sidebar + detail; sidebar shown only on the results route; other routes use the full width)
- Create: `apps/macos/Sources/SceneryApp/Views/SidebarView.swift`, `Style/BrandMark.swift`
- Create in SceneryKit: `SidebarCategory` (`all, skills, plugins, mcp`) + a pure function `ResultsSections.filtered(by:)` and `counts` per category; selection held in the existing results model as non-persisted state (default `.all`).
- Test: `apps/macos/Tests/SceneryKitTests/SidebarFilterTests.swift` — counts per category; filtering keeps the existing per-client grouping and order; `.all` equals today's sections exactly; a category with zero items yields empty sections; selection never changes what "Manage all" sends (it still sends the full on-screen list rule: assert the list sent equals the items visible under the current filter — if the existing rule is "exact list shown on screen", the filtered list is what is shown; pin this with a test and note it in the report).

**Interfaces — Consumes:** Task 1 styles. **Produces:** `SidebarCategory`, `model.sidebarSelection`, filtered sections for Task 3.

Steps: failing tests → implement → tests green → snapshots regenerate → commit.

### Task 3: Results screen as a portal table

**Files:** Modify `Views/ResultsView.swift`, `ItemRowView.swift`, `QuestionBar.swift`, `ActionNoticeView.swift`, `ErrorBanner.swift`.

- Title row: page title (28) with the "scanned" time as a 14pt muted line under it; trailing: Select menu (secondary), Scan again (secondary).
- Counts line → a row of stat tiles is NOT added; keep the single counts line, 14pt muted.
- Question banner: `scnCard` with 2pt accent border, section title, small body, three buttons (primary = the manage action; others secondary). Collapsed state: one secondary "Manage..." button in the title row.
- Table card: 2pt border, radius 8, header row on theadBackground with micro-label columns Name / Client / Check / State / Actions; rows 1pt dividers, hover accentWash. Name cell: name 15 medium + path 12 mono muted, middle-truncated. Check: chips. State: chip. Actions: `.outline` buttons (accent for Manage/Turn on, textMuted for Turn off, red for Remove), right-aligned, never clipped — at narrow widths the Client column hides first. Client grouping stays as section header bands (sectionHeaderBackground, title 13 semibold, count badge).
- Rows remain keyboard reachable; each row has a context menu with the same actions (HIG) built from the existing action list.
- Empty category: empty-state card (SF Symbol 30pt muted, 15pt line, 13pt faint line).
- Footer: Get report (primary sm), Request a demo (secondary sm), spacer, Restore original setup (ghost); scope text 12 faint.
- Notices and error banner: `scnNotice` (2pt tone border, radius 6, padding 10/14).

No new tests required beyond keeping the suite green (views are untested by design); regenerate snapshots; commit.

### Task 4: Remaining screens and sheets

**Files:** Modify `Views/WelcomeView.swift`, `StatusView.swift`, `EnableSyncView.swift`, `RestoreReportView.swift`, `PickerSheet.swift`, `ConflictSheet.swift`, `ConfirmationSheet.swift`, `UpgradeSheet.swift`, `LeadFormView.swift`, `ReportSavedView.swift`, `PresentationHost.swift`.

- Welcome / Status / Enable sync / Restore report: a centred `scnCard` (max width 560; 640 for Restore report) on the page background, page title inside, body 15, primary action as primary md button, secondary actions secondary, destructive Restore as danger.
- Sheets: card background, padding 24, dialog title (20 heavy), body 14 muted, actions right-aligned gap 8 (Cancel secondary — still the default key; confirm primary or danger). Form fields use `ScnTextFieldStyle` with micro uppercase labels above; error lines in the red notice style. Picker rows: checkbox toggles stay native; check text becomes chips. Conflict cards: `scnCard`, 2pt accent border when selected, SF Symbols instead of "✓"/"→" glyphs.
- The hidden Escape button and default-button wiring in `ConfirmationSheet` must be preserved exactly.

Regenerate snapshots; suite green; commit.

### Task 5: Guidelines and accessibility pass, build

- Add accessibility labels (from `Copy`) for chips, brand mark, icon-only controls, sidebar counts; mark decorative images hidden.
- Increase Contrast (`colorSchemeContrast == .increased`) switches borders to textMuted; Reduce Motion removes transitions.
- Verify with snapshots at min size, long-name fixtures, both themes; fix overlaps.
- Update `apps/macos` notes in `CLAUDE.md` (style layer, snapshot tool, the portal-vs-HIG rulings).
- `scripts/test.sh`, `cargo test -p scenery-cli --test app_contract`, `scripts/test_build_app.sh`, `scripts/build-app.sh` all pass; commit.
