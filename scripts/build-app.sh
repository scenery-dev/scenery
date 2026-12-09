#!/bin/sh
# build-app.sh: build Scenery for Mac and assemble dist/Scenery.app.
# Builds the runner (`scenery`, the bundled helper) and the SwiftUI app
# (apps/macos), assembles the bundle by hand (no Xcode), ad-hoc signs the
# helper and then the bundle, and verifies the signature. arm64 only for now.
# Then makes dist/Scenery-<version>-arm64.dmg (UDZO, with an Applications
# symlink) and dist/BUILD-INFO.txt (paths, runner version, git commit).
# Re-runnable from a clean tree: dist/ is rebuilt each time.
#
# Usage: scripts/build-app.sh [--no-dmg]
#
# A universal build is a later step (see apps/macos/README.md).
set -eu

usage() {
    echo "usage: scripts/build-app.sh [--no-dmg]" >&2
    exit 2
}

MAKE_DMG=1
case "$#:${1:-}" in
    0:) ;;
    1:--no-dmg) MAKE_DMG=0 ;;
    *) usage ;;
esac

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
# The short commit the app is built from, shown in Settings > About.
COMMIT=$(git rev-parse --short=7 HEAD 2>/dev/null || true)
if [ -n "$COMMIT" ] && [ -n "$(git status --porcelain --untracked-files=no)" ]; then COMMIT="$COMMIT-dirty"; fi
sed -e "s/@VERSION@/$VERSION/g" -e "s/@COMMIT@/$COMMIT/g" apps/macos/Resources/Info.plist.in >"$APP/Contents/Info.plist"
cp "$APP_BIN" "$APP/Contents/MacOS/SceneryApp"
cp target/release/scenery "$APP/Contents/MacOS/scenery"
cp apps/macos/Resources/AppIcon.icns "$APP/Contents/Resources/AppIcon.icns"
chmod 755 "$APP/Contents/MacOS/SceneryApp" "$APP/Contents/MacOS/scenery"

codesign --force -s - "$APP/Contents/MacOS/scenery"
codesign --force -s - "$APP"
codesign --verify --strict "$APP"
codesign --verify --strict "$APP/Contents/MacOS/scenery"
HELPER_VERSION=$("$APP/Contents/MacOS/scenery" --version | awk '{print $NF}')
if [ "$HELPER_VERSION" != "$VERSION" ]; then
    echo "build-app.sh: bundled helper reports $HELPER_VERSION, workspace version is $VERSION" >&2
    exit 1
fi

echo "built $APP ($VERSION)"
[ "$MAKE_DMG" -eq 1 ] || exit 0

DMG=dist/Scenery-$VERSION-arm64.dmg
STAGE=$(mktemp -d)
trap 'rm -rf "$STAGE"' EXIT
ditto "$APP" "$STAGE/Scenery.app"
ln -s /Applications "$STAGE/Applications"
rm -f dist/Scenery-*-arm64.dmg dist/BUILD-INFO.txt
hdiutil create -volname Scenery -srcfolder "$STAGE" -format UDZO -ov "$DMG" >/dev/null

RUNNER_VERSION=$("$APP/Contents/MacOS/scenery" --version)
GIT_COMMIT=$(git rev-parse HEAD)
if [ -n "$(git status --porcelain --untracked-files=no)" ]; then GIT_COMMIT="$GIT_COMMIT-dirty"; fi
BUILT_AT=$(date -u +%Y-%m-%dT%H:%M:%SZ)
{
    echo "app:            $ROOT/$APP"
    echo "dmg:            $ROOT/$DMG"
    echo "version:        $VERSION"
    echo "runner version: $RUNNER_VERSION"
    echo "git commit:     $GIT_COMMIT"
    echo "arch:           arm64"
    echo "built at:       $BUILT_AT"
    echo "dmg sha256:     $(shasum -a 256 "$DMG" | cut -d" " -f1)"
} >dist/BUILD-INFO.txt
cat dist/BUILD-INFO.txt
