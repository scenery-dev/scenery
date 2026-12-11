#!/bin/sh
# build-app.sh: build Scenery for Mac and assemble dist/Scenery.app.
# Builds the runner (`scenery`, the bundled helper) and the SwiftUI app
# (apps/macos), assembles the bundle by hand (no Xcode), ad-hoc signs the
# helper and then the bundle, and verifies the signature. arm64 only for now.
# Optional Developer ID signing and notarization (all env, no secrets in repo):
#   SCENERY_APP_SIGN_ID       codesign identity (hash or "Developer ID Application: ...").
#                             Signs helper, app (hardened runtime, timestamp) and dmg.
#   SCENERY_NOTARY_KEY        path to the App Store Connect API key (.p8)
#   SCENERY_NOTARY_KEY_ID     its key id
#   SCENERY_NOTARY_ISSUER     its issuer id
# With all three notary vars (and a sign id) the dmg is notarized and stapled.
# Without SCENERY_APP_SIGN_ID the build is ad-hoc signed as before.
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

SIGN_ID=${SCENERY_APP_SIGN_ID:-}
NOTARY_KEY=${SCENERY_NOTARY_KEY:-}
NOTARY_KEY_ID=${SCENERY_NOTARY_KEY_ID:-}
NOTARY_ISSUER=${SCENERY_NOTARY_ISSUER:-}
NOTARY_SET=0
[ -z "$NOTARY_KEY$NOTARY_KEY_ID$NOTARY_ISSUER" ] || NOTARY_SET=1
if [ "$NOTARY_SET" -eq 1 ]; then
    if [ -z "$NOTARY_KEY" ] || [ -z "$NOTARY_KEY_ID" ] || [ -z "$NOTARY_ISSUER" ]; then
        echo "build-app.sh: set all of SCENERY_NOTARY_KEY, SCENERY_NOTARY_KEY_ID and SCENERY_NOTARY_ISSUER, or none" >&2
        exit 2
    fi
    [ -n "$SIGN_ID" ] || { echo "build-app.sh: notarization needs SCENERY_APP_SIGN_ID" >&2; exit 2; }
    [ -f "$NOTARY_KEY" ] || { echo "build-app.sh: SCENERY_NOTARY_KEY is not a file: $NOTARY_KEY" >&2; exit 2; }
    [ "$MAKE_DMG" -eq 1 ] || { echo "build-app.sh: notarization needs the dmg (drop --no-dmg)" >&2; exit 2; }
fi

# Submits one file to Apple's notary service and waits; exits unless it is accepted.
notarize() {
    NOTARY_OUT=$(mktemp)
    xcrun notarytool submit "$1" --wait --output-format plist \
        --key "$NOTARY_KEY" --key-id "$NOTARY_KEY_ID" --issuer "$NOTARY_ISSUER" >"$NOTARY_OUT" || true
    NOTARY_STATUS=$(plutil -extract status raw "$NOTARY_OUT" 2>/dev/null || true)
    NOTARY_ID=$(plutil -extract id raw "$NOTARY_OUT" 2>/dev/null || true)
    rm -f "$NOTARY_OUT"
    if [ "$NOTARY_STATUS" != "Accepted" ]; then
        echo "build-app.sh: notarization of $1 is '${NOTARY_STATUS:-unknown}' (submission ${NOTARY_ID:-none})" >&2
        if [ -n "$NOTARY_ID" ]; then
            xcrun notarytool log "$NOTARY_ID" \
                --key "$NOTARY_KEY" --key-id "$NOTARY_KEY_ID" --issuer "$NOTARY_ISSUER" >&2 || true
        fi
        exit 1
    fi
    echo "notarized $1 (submission $NOTARY_ID)"
}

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

# The bundle holds two executables and no frameworks or dylibs. Sign inside-out
# (helper, then the bundle, which also seals SceneryApp); never --deep.
if [ -n "$SIGN_ID" ]; then
    codesign --force --options runtime --timestamp --sign "$SIGN_ID" "$APP/Contents/MacOS/scenery"
    codesign --force --options runtime --timestamp --sign "$SIGN_ID" "$APP"
else
    codesign --force -s - "$APP/Contents/MacOS/scenery"
    codesign --force -s - "$APP"
fi
codesign --verify --strict "$APP"
codesign --verify --strict "$APP/Contents/MacOS/scenery"
if [ -n "$SIGN_ID" ]; then
    codesign --verify --strict --deep "$APP"
    codesign -dv "$APP" 2>&1 | grep '^TeamIdentifier='
fi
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
# The app carries its own ticket, so a copy dragged out of the dmg passes Gatekeeper offline.
if [ "$NOTARY_SET" -eq 1 ]; then
    ditto -c -k --keepParent "$APP" "$STAGE/Scenery.zip"
    notarize "$STAGE/Scenery.zip"
    rm -f "$STAGE/Scenery.zip"
    xcrun stapler staple "$APP"
    xcrun stapler validate "$APP"
fi
ditto "$APP" "$STAGE/Scenery.app"
ln -s /Applications "$STAGE/Applications"
rm -f dist/Scenery-*-arm64.dmg dist/BUILD-INFO.txt
hdiutil create -volname Scenery -srcfolder "$STAGE" -format UDZO -ov "$DMG" >/dev/null

if [ -n "$SIGN_ID" ]; then
    codesign --force --timestamp --sign "$SIGN_ID" "$DMG"
    codesign --verify --strict "$DMG"
fi
if [ "$NOTARY_SET" -eq 1 ]; then
    notarize "$DMG"
    xcrun stapler staple "$DMG"
    xcrun stapler validate "$DMG"
fi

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
