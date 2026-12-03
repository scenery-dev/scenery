#!/bin/sh
# build-app.sh: build Scenery for Mac and assemble dist/Scenery.app.
#
# Usage: scripts/build-app.sh --no-dmg
#
# Builds the runner (`scenery`, the bundled helper) and the SwiftUI app
# (apps/macos), assembles the bundle by hand (no Xcode), ad-hoc signs the
# helper and then the bundle, and verifies the signature. arm64 only for now.
# The .dmg step does not exist yet, so --no-dmg is required.
set -eu

usage() {
    echo "usage: scripts/build-app.sh --no-dmg" >&2
    exit 2
}

[ "$#" -eq 1 ] && [ "$1" = "--no-dmg" ] || usage

ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"

VERSION=$(sed -n 's/^version = "\([^"]*\)".*/\1/p' Cargo.toml | head -n 1)
[ -n "$VERSION" ] || { echo "build-app.sh: no version in Cargo.toml" >&2; exit 1; }

cargo build --release -p scenery-cli
swift build -c release --package-path apps/macos
APP_BIN=$(swift build -c release --package-path apps/macos --show-bin-path)/SceneryApp

umask 022
export COPYFILE_DISABLE=1
APP=dist/Scenery.app
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
sed "s/@VERSION@/$VERSION/g" apps/macos/Resources/Info.plist.in >"$APP/Contents/Info.plist"
cp "$APP_BIN" "$APP/Contents/MacOS/SceneryApp"
cp target/release/scenery "$APP/Contents/MacOS/scenery"
cp apps/macos/Resources/AppIcon.icns "$APP/Contents/Resources/AppIcon.icns"
chmod 755 "$APP/Contents/MacOS/SceneryApp" "$APP/Contents/MacOS/scenery"

codesign --force -s - "$APP/Contents/MacOS/scenery"
codesign --force -s - "$APP"
codesign --verify --strict "$APP"

echo "built $APP ($VERSION)"
