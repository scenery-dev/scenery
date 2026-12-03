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

# Runner fixtures in Fixtures/runner/ (check, then regenerate after a runner JSON change)
cargo test -p scenery-cli --test app_contract
SCENERY_UPDATE_APP_FIXTURES=1 cargo test -p scenery-cli --test app_contract
```

A `swift run` build finds the helper through `SCENERY_APP_HELPER=<path to scenery>`.

## Packaging notes

- The build is arm64 only. A universal build needs: `rustup target add x86_64-apple-darwin`; `cargo build --release --target x86_64-apple-darwin`; `swift build -c release --triple x86_64-apple-macosx12.0` (multi-`--arch` needs XCBuild, which needs Xcode); then `lipo -create` for both executables, and a `-universal` dmg name.
- The bundle is ad-hoc signed (`codesign -s -`), not notarized. Downloaded copies are quarantined and Gatekeeper will warn until Apple enrollment lands.
- `scripts/smoke-app-vm.sh` installs for the current user at `~/Applications/Scenery.app`, runs `inventory --json`, launches the app, kills it, and checks nothing was written (Application Support is compared by name only, since a running runner rewrites files there).
