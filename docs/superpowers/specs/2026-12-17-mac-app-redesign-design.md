# Scenery for Mac: design direction (proposal, not approved)

Parent brief: `../2026-12-16-portal-unslop/DIRECTION.md` (owner approved). Colours, vocabulary, status words, undo/confirm rules and the cue light come from there. This file says only what differs because it is a native Mac app. Nothing in `scenery/` is changed until the owner approves the side-by-sides.

## Direction
- **Product.** Shows a person every AI tool on this one Mac, what is wrong with any of them, and fixes what only this Mac can fix.
- **Character.** Calm, exact, a little warm (same as the portal).
- **World.** The same theatre, seen from one seat: one Mac, one cue light.
- **Moments.** Welcome (the stage image, used once) and the empty "Action needed" state. Nothing else is decorated.
- **Signature.** The amber cue light: "waiting on you", nothing else. Sidebar row, status, menu bar item.

## Same as the portal
Colour roles and hex values (light and dark), teal as the only accent, amber only for "waiting on you", red only for broken or destructive, one verb per action, one typed status per row with no subtext beside it, one primary button per screen, at most one visible row action, undo instead of a dialog when reversible, dialogs only for what cannot be undone, sentence case, no trailing periods on single-line text, weights 400 and 500, 4px grid, 1px hairlines, no boxes in boxes, nothing extra below a list, empty cells stay empty.

## Native instead of web
- **Font:** SF Pro and SF Mono (system), not Inter. Sizes 11 (column heads, meta), 13 (body, rows, controls), 15/500 (section title), 22/500 (detail page title). SF Symbols, regular weight, not lucide.
- **Frame:** unified toolbar and a full-height source-list sidebar in the system material, following light/dark. No web top bar, no logo tile in the window, no account menu. Selection is the teal accent wash. Option B to draw once for the owner: the same window with the portal's dark wings sidebar.
- **Page header on lists = the window title and subtitle** ("All tools", "13 tools, scanned 2 minutes ago"). No second big heading inside the page. Page actions and search are toolbar items.
- **Lists are Mac tables:** flush to the content area, sortable column headers, row height 32 or less where one line, click selects, shift/cmd multi-select instead of checkboxes and "Select all", double-click or Return opens, right-click has every action, Delete removes, Space is not used. Arrow keys work.
- **Detail is a page with Back** (as today, and as the portal's Detail template): title, status, actions, then main column and a facts column that drops below at the minimum size.
- **Sheets and alerts** are Mac sheets: buttons bottom right, Cancel left of the action, Return = default, Esc = cancel. Default is never the destructive one.
- **Settings** is the standard Settings window with grouped form rows.
- **Control sizes** are the Mac's: regular 28 in pages and sheets, small 22 in rows. Radius follows the system controls.
- **Menu bar, shortcuts, VoiceOver** are part of the design. Every toolbar action is in the menus.
- **Windows later:** roles, words, columns and page templates are shared; only frame, font, icons and control shapes are per platform. Note anything that would not carry over.

## Free and paid
One app, one layout. Paid adds: the Teams statuses, portal links, the Runner section in Settings, the menu bar item, sign-in trouble. Free adds: Marketplace, "Scenery for Teams" in Settings. Free never shows a disabled or locked paid control inside a list. In paid mode the portal manages tools: never propose a portal job in the app.

## Owner decisions this must respect
- 2026-12-14: no chips wall, no on/off state, problems live in Action needed, Archive exists, blocked tools only in Action needed, words "Add to Scenery", "Remove", "Add back". No "Manage", "Enable", "Disable".
- 2026-12-16: undoable action acts at once and its button becomes Undo; not undoable = confirmation naming the loss; ellipsis only when a dialog opens.
- 2026-12-15: status is one typed value, no free text.
- Edits: "Edited, local only" until published (2026-12-17).

## Proposals that change an earlier owner decision: draw them, label them "Owner decision"
1. **Marks to a Status column.** Today a row has a lone coloured shape whose meaning needs a tooltip. Proposal: a Status column with the portal's 6px dot and the portal's word as plain text, no chip fill. Keeps the 14 Dec goal (quiet) and the 15 Dec rule (typed, queryable). Words must be the portal's: map every `ItemSync.state` to the portal vocabulary. Free mode column is "Check": Passed, Warning, Critical, Not checked, only if the runner's JSON already supports it.
2. **Red Remove on every row to a "..." menu**, right-click, Delete key and the detail page, as in the portal's My tools. After Remove the row still reads Removed with a visible Undo button.
3. **Red count badge to the amber cue light and count.**

## Rules for mocks
- Use the same items, counts and states as the "before" render so the comparison is fair. Only data the runner or app already has; anything else is marked "needs runner work".
- Every capability on the "before" screen is still reachable; list anything moved and where it went.
- Real sizes: window 1100x680 and minimum 900x560, Settings 720 wide.

## Rulings after the audits (they win over anything above)
1. **All tools lists every tool**, in both modes, including ones that need action, are turned off, or are revoked. Same as the portal. Owner decision (14 Dec hid blocked tools from it).
2. **Free "Check" column:** Critical (red dot), Warning (amber dot), No findings (no dot, secondary text), Not checked (grey ring; also used for the runner's "incomplete"). Never "Passed" or "Safe".
3. **Paid "Status" column** uses the mapping in `audit/paid.md` section 3: the portal's words and dot colours. `failed` with scan_rejected or secrets_detected = Held; `in_review` = Waiting for IT; `synced`/`approved` = Installed; blocked = Revoked.
4. **Action needed = the portal's ruling 21:** only what is broken or stuck until this person acts. Revoked, Rejected and Turned off are statuses in All tools, not action items. Owner decision. Every Action needed row's button is the fix itself (Choose a copy, Compare, Review finding), not "Details" where a real fix exists. Free tools with a finding stay in Action needed, as the owner decided.
5. **Row menu stays:** a quiet "..." at the row end, as in the portal, plus right-click, Delete key and the menu bar's Tool menu. A menu nobody can see is not enough. Remove is never only in right-click.
6. **Remove:** free = acts at once, Undo. Teams = keeps its confirmation until the runner can reinstall; draw it that way and mark "Undo needs runner work".
7. **Irreversible confirmation: no default button.** Return does nothing, Esc cancels. Other sheets: the drawn default is the real default.
8. **Menu bar icon is a monochrome template**, with a dot when something waits. Same count as the sidebar, always.
9. **Settings: 600 wide, toolbar panes.** Free: General, Scenery for Teams. Paid: General, Account, Runner.
10. **Sidebar, both modes:** All tools, Action needed, then Skills, MCP servers, Plugins, then Archive, then (free) Marketplace as a normal list section with its repositories, reachable by arrow keys. System selection, teal.
11. **Teams offers in free mode** live in Settings > Scenery for Teams and Welcome, not on tool pages or under lists. Owner decision (it touches sales). The footer sentence about the basic check moves to the detail page's check section and the column header's tooltip.
12. "Turn on" for a tool with a finding keeps asking first, as today.
13. Words the owner banned stay banned (Enable sync -> Connect to your team).
14. Every mock keeps the fixture's real tool names and counts. Mark each change as: no new data / needs runner work / needs backend work.

## Owner review, 2026-12-17 (wins over everything above)
The owner reviewed all 26 pairs: "The rest looks good to me." Accepted as drawn: Status column, Remove in the "..." menu, All tools lists everything, Action needed per the portal's rule, system sidebar (Option A), Teams offers only in Settings and Welcome, two columns (Status and Check) in free mode. Two changes:
1. **Diffs use the standard colours:** red = removed, green = added, in every side-by-side or unified diff. No neutral or teal diff tint.
2. **Welcome has no stage image.** Text only for now. The owner will make a simplified 2-3 colour logo for app use later; do not invent one.
Not yet approved: starting the build.
