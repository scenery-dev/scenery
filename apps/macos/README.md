# Scenery for Mac

SwiftUI app (Swift package, no Xcode) that drives the bundled `scenery` helper with `--json`.

```sh
cd apps/macos
swift build                  # debug build
scripts/test.sh              # all tests (swift-testing under the Command Line Tools)
scripts/test.sh --filter CopyTests

cd ../..
scripts/build-app.sh                   # dist/Scenery.app, dist/Scenery-<version>-arm64.dmg, dist/BUILD-INFO.txt
scripts/build-app.sh --no-dmg          # the .app only
scripts/test_build_app.sh              # build, then check bundle, signature, libs, dmg
# On a stock Mac (POSIX sh only): sh scripts/smoke-app-vm.sh <Scenery.app or .dmg>
swift apps/macos/scripts/make-icon.swift   # regenerate Resources/AppIcon.icns

# Runner fixtures in Fixtures/runner/ (inventory, local, status, remove-agent, doctor,
# sync-status, restart, sign-out): check, then regenerate after a runner JSON change
cargo test -p scenery-cli --test app_contract
SCENERY_UPDATE_APP_FIXTURES=1 cargo test -p scenery-cli --test app_contract
```

A `swift run` build finds the helper through `SCENERY_APP_HELPER=<path to scenery>`.

## How the app behaves

The window has a sidebar and a list. The sidebar has All tools, Skills, MCP servers, Plugins, the Archive and, on a Mac without a Scenery runner, the Marketplace with its repositories. The words are the portal's. Everything below holds for both modes unless it says otherwise.

- **Launch** writes nothing and runs nothing in free mode. It shows the saved list as it was, or Welcome if there is none. Get started and Refresh scan this Mac.
- **Welcome** is text only. It waits for the owner's logo.
- **All tools** lists every tool on this Mac, including tools that need action, are turned off or are revoked. Each row shows its Status, and in free mode its Check (Critical, Warning, No findings, Not checked). Free mode has one table, Teams mode has another with the portal's Status words (Installed, Local, Syncing, Awaiting approval, Held, Rejected, Revoked, Turned off, Listed only).
- **The account footer** is pinned to the bottom of the sidebar on every main-window page, under a hairline; the list scrolls above it and the footer never scrolls away (it stays at the minimum window height). It reads the same state as Settings > Account (decisions in `AccountFooter`). Free mode: person-circle icon, "Not signed in", "This Mac only" and one quiet accent link, "Connect to your team…" (the same Connect flow as Settings; absent where Connect is not offered). Teams mode: one row with a chevron-up-down that opens a menu: Open Account settings, Open the portal (leaves-app arrow), then Sign out… (the usual confirmation; greyed while a command runs or when the server is unknown). The row shows the person's name with an initials circle and the organisation beneath when a name is known; the name is `user_name` from `scenery status --json` (the display name cached at sign-in), dropped only when it is empty or equals the full email; the backend's placeholder (the part of the email before the @) is shown as the name for now. Initials are the first letters of the first and last part, split at spaces, `.`, `_` and `-` (one part gives one letter). The tooltip carries the name with the full email under it. With no name it shows the email (truncated in the middle, full value in the tooltip) with the person-circle icon. Settings > Account lists the same name in a Name row. A sign-in problem replaces the identity with its existing words (Sign-in ended, Signed out by IT, Sign-in can't be read, Not signed in, Signing in…) and an unreadable status shows "Account"; never a blank. The VoiceOver label is "Signed in as … · …". It is a normal key-view stop; it adds no shortcut and does not touch the sidebar's arrow-key selection.
- **Open in portal** (Teams mode only: the row menu, the bell and a secondary button in the detail header) opens the tool's own portal page, built by one function (`PortalLinks.url(for:registry:)`): a skill by its server id, an MCP server by its catalog id and a plugin by its slug, all from the runner's inventory (`sync.skill_id`, `portal_id`). A tool the portal does not know yet opens the matching list.
- **Protected tools** (Anthropic's official plugins, Codex's `openai-` plugins and Scenery's own entries) are hidden while their check has nothing to say. One whose check found something, or was cut short, is listed read-only: it has no Remove, Turn off or Add to Scenery, and it is counted, has its page with the findings, is in the saved report and is in Action needed like any tool with findings. One rule decides this (`ResultsSections.isListed`).
- **Hidden characters** (bidi controls, zero-width characters and other invisible control or format characters) are shown as codes like ⟨U+202E⟩, so what you read is what an agent reads. This holds in the compare diffs, in names, paths, descriptions and findings, and in the saved report (`VisibleText`). A zero-width joiner inside an emoji stays in names; in a diff it is always a code. A comparison that holds any of them shows one line above the diff: "This comparison contains hidden characters. They are shown as codes like ⟨U+202E⟩."
- **Action needed** holds only what waits on you. It has no sidebar row: it is reached from the toolbar bell, from "Show all N" in the bell's popover, from the menu bar item and from the notices that link to it, and while its page shows no sidebar row is highlighted. Its one button is the fix itself (Choose a copy, Compare, Review finding, Add to Scenery, Open in portal), not a Details button where a real fix exists. Revoked, Rejected and Turned off tools stay in All tools with their status word.
- **Show in Finder** opens the tool's files. For a skill Scenery turned off in free mode the runner has moved the folder into its data folder and reports that place as `stored_path` in `inventory --json`; the detail page's Path still shows where the skill goes back to when turned on, but Show in Finder (detail page, row menu) opens the stored copy (`InventoryItem.revealPath`). If an item is gone, Finder opens the nearest folder above it, or the app says it is not there.
- **The bell** (SF Symbol `bell`, tooltip and VoiceOver label "Action needed", value "3 waiting" or "No action needed") sits in the toolbar of every main-window page, just left of Search (right-most where a page has no Search; in Teams mode the Portal menu stays left of it). It carries an amber count badge, hidden at 0; the count is the one Action needed count (also the menu bar's N). It is a normal key-view stop: Space or Return opens the popover.
- **The bell's popover** is a native transient popover (an outside click or Esc closes it and the keyboard returns to where it was), about 360 wide. It lists up to five waiting tools in the Action needed page's order: kind icon, name and the tool's one fix button (the page's own button and action, closing the popover first), and the Why on a second line (free mode with its dot, Teams mode plain text). A click on the row outside the button opens the tool's page. With more than five waiting its last line is "Show all N", which opens the Action needed page; with nothing waiting it is the single line "No action needed". It follows the list while it is open.
- **Remove:** in free mode it acts at once, the row reads Removed and its button becomes Undo, which adds the tool back from the Archive; a tool installed from the Marketplace is the exception and asks first, because the Archive does not hold it. In Teams mode it always asks first, because the app cannot reinstall it.
- **Mouse-over:** a table row under the pointer gets a faint neutral tint (`Theme.Tokens.rowHover`), weaker than the selection. It is pointer-only: it never changes selection, keyboard or VoiceOver, a selected row shows none, and it clears when the pointer leaves, the table scrolls or reloads, or the window stops being key. Table rows are 40 pt tall (`Theme.Metric.rowHeight`).
- **Every row action** is in the row's "..." menu, in the right-click menu, in the Tool menu and on the Delete key. Removing is never only in the right-click menu.
- **Confirmations** for what cannot be undone name what is lost and have no default button: Return does nothing, Esc cancels. Other sheets have the drawn default.
- **Settings** (Cmd-,) has toolbar panes. Free mode: General and Scenery for Teams. Teams mode: General, Account and Runner.
- **Menu bar item** (Teams mode only) is a template icon with a dot when something waits. Its Action needed line reads "Action needed: N", the same N as the bell's badge, and "No action needed" at 0. The dot shows for the Action needed count, when you need to sign in again and when this Mac needs to be paired again, and for nothing else.
- **Scanning** a Mac with a full runner installed only reads; nothing runs on a timer.
- **Rescan (Teams mode):** the list is rescanned once at launch and when the runner reports a change, while the window shows, the app is idle and no sheet is up. It never moves the user off the open page.
- **Start at login:** on macOS 13 and later, Teams mode registers the app as a login item. A login launch shows no window. Free mode never does.

### Type scale

The type is the portal's scale plus one point, by owner decision (2026-12-18): caption 12, body 14, heading 16, title 24, mono 13 (small mono 12), regular and medium only. Every size is set in `Theme.Font` (`Theme.Font.NS` for AppKit); system menus and the menu bar keep the system size. Welcome's window is 600 x 396.

### Launching a test build over SSH

Open the app with its SSH variables removed:

```sh
env -u SSH_CLIENT -u SSH_CONNECTION -u SSH_TTY open /path/to/Scenery.app
```

The bundled runner treats an SSH environment as headless and then does not open the browser for sign-in.

## Packaging notes

- The build is arm64 only. A universal build needs: `rustup target add x86_64-apple-darwin`; `cargo build --release --target x86_64-apple-darwin`; `swift build -c release --triple x86_64-apple-macosx12.0` (multi-`--arch` needs XCBuild, which needs Xcode); then `lipo -create` for both executables, and a `-universal` dmg name.
- By default the bundle is ad-hoc signed (`codesign -s -`) and not notarized; downloaded copies are quarantined and Gatekeeper will warn. For a Developer ID signed, hardened-runtime, notarized and stapled app and dmg, set `SCENERY_APP_SIGN_ID` (identity hash or `Developer ID Application: ...`) plus `SCENERY_NOTARY_KEY` (path to the App Store Connect `.p8`), `SCENERY_NOTARY_KEY_ID` and `SCENERY_NOTARY_ISSUER`, then run `scripts/build-app.sh`. Signing alone needs only the sign id; the three notary vars go together and need the sign id. No entitlements file is needed.
- `scripts/smoke-app-vm.sh` installs for the current user at `~/Applications/Scenery.app`, runs `inventory --json`, launches the app, kills it, and checks nothing was written (Application Support is compared by name only, since a running runner rewrites files there).
