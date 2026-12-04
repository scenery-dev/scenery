#!/bin/sh
# Renders every screen and sheet of the app to PNGs (light and dark, 1000x640
# and the minimum window size) from the runner fixtures, off-screen: no
# window is shown and no screen-recording permission is needed.
#
# Usage: scripts/snapshots.sh <output dir>
set -eu

if [ $# -ne 1 ]; then
    echo "usage: scripts/snapshots.sh <output dir>" >&2
    exit 2
fi

cd "$(dirname "$0")/.."
mkdir -p "$1"
out=$(cd "$1" && pwd)
swift build >&2
exec "$(swift build --show-bin-path)/SceneryApp" --render-snapshots "$out"
