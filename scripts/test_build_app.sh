#!/bin/sh
# test_build_app.sh: build the Mac app and dmg and check the result (dev Mac only).
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"
fails=0
check() { # name, command...
    name=$1; shift
    if "$@" >/dev/null 2>&1; then echo "PASS $name"; else echo "FAIL $name"; fails=$((fails + 1)); fi
}

sh -n scripts/build-app.sh || exit 1
scripts/build-app.sh || { echo "FAIL build-app.sh"; exit 1; }

VERSION=$(sed -n 's/^version = "\([^"]*\)".*/\1/p' Cargo.toml | head -n 1)
APP=dist/Scenery.app
DMG=dist/Scenery-$VERSION-arm64.dmg
PLIST=$APP/Contents/Info.plist
SM=$APP/Contents/MacOS/SceneryApp
HELPER=$APP/Contents/MacOS/scenery

check "dmg exists" test -f "$DMG"
check "BUILD-INFO.txt exists" test -s dist/BUILD-INFO.txt
check "CFBundleExecutable" test "$(plutil -extract CFBundleExecutable raw "$PLIST")" = SceneryApp
check "LSMinimumSystemVersion" test "$(plutil -extract LSMinimumSystemVersion raw "$PLIST")" = 12.0
for b in "$SM" "$HELPER"; do
    check "exists $b" test -x "$b"
    check "arm64 $b" test "$(lipo -archs "$b")" = arm64
    bad=$(otool -L "$b" | tail -n +2 | awk '{print $1}' | grep -v -e '^/usr/lib/' -e '^/System/Library/' || true)
    check "system libs only $b" test -z "$bad"
done
check "codesign verify" codesign --verify --strict "$APP"
check "codesign verify helper" codesign --verify --strict "$HELPER"
check "helper version equals workspace version" test "$("$HELPER" --version | awk '{print $NF}')" = "$VERSION"

MNT=$(mktemp -d)
if hdiutil attach -nobrowse -readonly -mountpoint "$MNT" "$DMG" >/dev/null 2>&1; then
    check "dmg holds Scenery.app" test -d "$MNT/Scenery.app"
    check "dmg Applications symlink" test "$(readlink "$MNT/Applications")" = /Applications
    check "dmg app verifies" codesign --verify --strict "$MNT/Scenery.app"
    hdiutil detach "$MNT" >/dev/null 2>&1
else
    echo "FAIL dmg mounts"; fails=$((fails + 1))
fi
rmdir "$MNT" 2>/dev/null

check "smoke script syntax" sh -n scripts/smoke-app-vm.sh
hits=$(grep -n -i -w -e python -e python3 -e brew -e jq -e swift -e cargo -e xcrun -e gh -e minisign scripts/smoke-app-vm.sh || true)
check "smoke script has no forbidden tools" test -z "$hits"
[ -z "$hits" ] || echo "$hits"

if [ "$fails" -eq 0 ]; then echo "all checks passed"; else echo "$fails check(s) failed"; exit 1; fi
