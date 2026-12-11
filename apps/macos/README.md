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

Launching writes nothing and runs nothing: a saved scan is shown as it was, otherwise Welcome waits. **Get started** (one informed click) and every **Refresh** scan this Mac, take over managing every unmanaged skill (originals are backed up and Restore original setup brings them back), turn off tools that fail the basic check, and rescan. A short notice under the results title says what happened; the backup folder, Restore original setup, Enable sync, Request a demo and Get a report live on the Settings page (sidebar, Cmd-,). Differing copies of a skill are never decided for the user; they keep a Manage button. Enabling a tool that failed the check asks first and is remembered until its content changes. MCP servers are listed only. With a full runner installed the app only scans. Restore original setup returns to Welcome and nothing runs until Get started.

With a runner (paid mode) the Status screen has Open Settings, and Settings shows a Runner section instead of the Teams and Report cards: the runner's state, account, server, last sync, version, who installed it and tools with errors, with Run a check (`doctor --json`, then `sync status --json`), Restart runner (`daemon restart --json`), Refresh and Sign out (`auth logout --json`). Sign out is offered only for a runner this app installed; it removes that runner too. Nothing runs on a timer. The launchd label is `dev.scenery.agent`; the runner removes the old `com.scenery.agent` job when it installs or uninstalls.

## Packaging notes

- The build is arm64 only. A universal build needs: `rustup target add x86_64-apple-darwin`; `cargo build --release --target x86_64-apple-darwin`; `swift build -c release --triple x86_64-apple-macosx12.0` (multi-`--arch` needs XCBuild, which needs Xcode); then `lipo -create` for both executables, and a `-universal` dmg name.
- By default the bundle is ad-hoc signed (`codesign -s -`) and not notarized; downloaded copies are quarantined and Gatekeeper will warn. For a Developer ID signed, hardened-runtime, notarized and stapled app and dmg, set `SCENERY_APP_SIGN_ID` (identity hash or `Developer ID Application: ...`) plus `SCENERY_NOTARY_KEY` (path to the App Store Connect `.p8`), `SCENERY_NOTARY_KEY_ID` and `SCENERY_NOTARY_ISSUER`, then run `scripts/build-app.sh`. Signing alone needs only the sign id; the three notary vars go together and need the sign id. No entitlements file is needed.
- `scripts/smoke-app-vm.sh` installs for the current user at `~/Applications/Scenery.app`, runs `inventory --json`, launches the app, kills it, and checks nothing was written (Application Support is compared by name only, since a running runner rewrites files there).
