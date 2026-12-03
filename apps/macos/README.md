# Scenery for Mac

SwiftUI app (Swift package, no Xcode) that drives the bundled `scenery` helper with `--json`.

```sh
cd apps/macos
swift build                  # debug build
scripts/test.sh              # all tests (swift-testing under the Command Line Tools)
scripts/test.sh --filter CopyTests

cd ../..
scripts/build-app.sh --no-dmg          # dist/Scenery.app, ad-hoc signed
swift apps/macos/scripts/make-icon.swift   # regenerate Resources/AppIcon.icns

# Runner fixtures in Fixtures/runner/ (check, then regenerate after a runner JSON change)
cargo test -p scenery-cli --test app_contract
SCENERY_UPDATE_APP_FIXTURES=1 cargo test -p scenery-cli --test app_contract
```

A `swift run` build finds the helper through `SCENERY_APP_HELPER=<path to scenery>`.
