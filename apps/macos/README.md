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

Launching writes nothing and runs nothing in free mode: a saved scan is shown as it was, otherwise Welcome waits (Teams mode rescans once, see below). **Get started** (one informed click) and every **Refresh** scan this Mac, take over managing every unmanaged skill (originals are backed up and Restore original setup brings them back), turn off tools that fail the basic check, and rescan. A short notice under the results title says what happened; the backup folder, Restore original setup, Enable sync, Request a demo and Get a report live on the Settings page (sidebar, Cmd-,). Differing copies of a skill are never decided for the user; they keep a Manage button. Add to Scenery, Turn on, Remove duplicate and a Marketplace Update or Uninstall ask first (the app cannot undo them); a Marketplace Install and a free-mode Add back act at once and their button turns into Undo. MCP servers are listed only. A managed skill or a plugin Scenery installed offers Remove, not Disable (it acts at once: the row stays, reads Removed and offers Undo, which adds it back from the Archive; a Marketplace tool asks first, since it can only be installed again); a tool turned off by the check keeps Enable; only a plugin Claude Code installed itself offers Disable. With a full runner installed the app only scans. Restore original setup returns to Welcome and nothing runs until Get started.

With a runner (paid mode) the Status screen has Open Settings, and Settings shows a Runner section instead of the Teams and Report cards: the runner's state, account, server, last sync, version, who installed it and tools with errors, with Run a check (`doctor --json`, then `sync status --json`), Restart runner (`daemon restart --json`), Refresh and Sign out (`auth logout --json`). Sign out is offered only for a runner this app installed; it removes that runner too. Nothing runs on a timer. The launchd label is `dev.scenery.agent`; the runner removes the old `com.scenery.agent` job when it installs or uninstalls.

## Teams mode

A Mac with a full runner signed in to Scenery Teams. Free mode is unchanged and never shows any of this.

- **State column:** one status pill per tool from the runner's sync state, three values: Portal (cloud symbol, green; managed and available on the portal: synced or approved), Local (laptop symbol, gray; only available on this Mac) or Disabled (pause symbol, gray; a copy that is off: turned off by the user, or held by Scenery for any reason). The tool's page adds a line saying why (Duplicate, Contains a secret, Waiting for IT review, Blocked by IT, Not approved by IT, Couldn't sync, Turned off) and what fixes it; held, failed, blocked and rejected rows carry a warning triangle by the name. A turned-off own skill keeps its Enable button in the list. A Claude Code plugin the user turned off reads "disabled" in place of the pill. Status pills and row actions (Enable, Manage, Install) share one shape: 24pt capsule, 12pt sentence-case text; actions are tinted and darken on hover. A merged row shows its worst copy. "Blocked by IT" is only IT's revoke; a sync the security check refused reads "Couldn't sync" and its page says the check refused it.
- **Duplicates:** a differing copy beside the user's own published (synced) skill reads Disabled, and its page says "Duplicate: another copy of this skill is already published." with the copy's path. The one-click recommendation is **Remove duplicate** (the row's State button and the page's primary button; runs `sync choose --keep <published copy>`: the duplicate goes to the restore backups and comes back with Restore original setup, nothing is deleted). A menu beside it offers **Compare…** (`sync compare`, read-only: a sheet with the files that differ and a unified line diff of the selected one, published copy to this copy, 3 lines of context, at most 10,000 lines per file pair; binary, secret-named, large, link and folder entries are described, not diffed) and **Use this copy instead…** (asks first, Cancel is the default; runs `sync choose --use`: both copies are backed up, this copy's content becomes the skill's, an own skill gets a new private version and a catalog skill a private branch submitted for IT review from the portal; the notice shows the runner's words, the backups with Show in Finder and, for a catalog skill, Open in portal). Beside a catalog skill there is no Remove duplicate (the runner keeps only an own copy): Compare… is the primary.
- **Choose a copy:** when copies of a skill differ and none is published the runner holds them all ("Duplicate: two copies of this skill differ."). The sheet lists each copy with its last change; picking one runs `sync choose --keep`. The other copy goes to the restore backups and comes back with Restore original setup or `scenery uninstall`. Compare… sits in the menu beside it.
- **Rescan:** the list is rescanned once at launch when the status says Teams, and on `dev.scenery.agent.changed` while the window shows, the app is idle and no sheet is up (coalesced: one running, at most one queued). It never disables a control or shows the Refresh spinner, and an action the user starts meanwhile runs at once (the automatic result is then dropped). It never moves the user: the open page and tool stay, a tool that is gone falls back to the list. No timers; free mode never rescans by itself.
- **Remove and Enable:** for the user's own skills only. Remove (in the row's menu and on its page, after a confirmation) runs `local remove`: the skill leaves every AI client on this Mac, the row disappears and a notice says "Removed <name>. You can add it again from the Scenery portal." with Open the portal (the user's skills there). A skill turned off earlier keeps Enable (`local enable`). There is no Disable for skills; the portal manages everything else.
- **Portal links:** Open in portal on each row, plus Open the portal, Share with your team and Request an MCP server.
- **Sign in again:** in Settings, Runner section, when the runner cannot read its sign-in. It uses the runner's own server and only when that is a `scenery.dev` https origin; otherwise a line says why. Sign out is disabled for the same reason.
- **Menu bar item:** Teams mode only. It shows when something needs the user (a dot), the last sync, one "Action needed (N)" line (a disabled "No action needed" at 0) that opens the window on the results list with the sidebar's "Needs you" filter (the same N as that row's count; membership is the ids in `sync attention`, one tool per merged row), Sync now, Open Scenery, Open the portal and Quit. It re-reads `sync attention --json` when the menu opens and on `dev.scenery.agent.changed`; there are no timers. Closing the window keeps the app running with no Dock icon; Quit is in the menu.
- **Start at login:** on macOS 13 and later, Teams mode registers the app as a login item (`SMAppService`). A login launch shows no window. Never in free mode; a Mac that is no longer on Teams turns it off.

## Packaging notes

- The build is arm64 only. A universal build needs: `rustup target add x86_64-apple-darwin`; `cargo build --release --target x86_64-apple-darwin`; `swift build -c release --triple x86_64-apple-macosx12.0` (multi-`--arch` needs XCBuild, which needs Xcode); then `lipo -create` for both executables, and a `-universal` dmg name.
- By default the bundle is ad-hoc signed (`codesign -s -`) and not notarized; downloaded copies are quarantined and Gatekeeper will warn. For a Developer ID signed, hardened-runtime, notarized and stapled app and dmg, set `SCENERY_APP_SIGN_ID` (identity hash or `Developer ID Application: ...`) plus `SCENERY_NOTARY_KEY` (path to the App Store Connect `.p8`), `SCENERY_NOTARY_KEY_ID` and `SCENERY_NOTARY_ISSUER`, then run `scripts/build-app.sh`. Signing alone needs only the sign id; the three notary vars go together and need the sign id. No entitlements file is needed.
- `scripts/smoke-app-vm.sh` installs for the current user at `~/Applications/Scenery.app`, runs `inventory --json`, launches the app, kills it, and checks nothing was written (Application Support is compared by name only, since a running runner rewrites files there).
