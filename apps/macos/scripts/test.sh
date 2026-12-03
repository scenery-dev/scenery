#!/bin/sh
# Runs the SceneryKit tests (swift-testing) under the Command Line Tools.
#
# The Command Line Tools ship Testing.framework but no XCTest, and
# `swift test` only finds Testing when the framework search path and two
# rpaths are passed on the command line (as unsafeFlags in Package.swift the
# tests build but zero of them run). A run that reports no tests is a
# failure here.
#
# Usage: scripts/test.sh [swift test arguments, e.g. --filter CopyTests]
set -u

cd "$(dirname "$0")/.." || exit 2

CLT=/Library/Developer/CommandLineTools/Library/Developer
if [ -d "$CLT/Frameworks/Testing.framework" ]; then
    set -- -Xswiftc -F -Xswiftc "$CLT/Frameworks" \
        -Xlinker -F -Xlinker "$CLT/Frameworks" \
        -Xlinker -rpath -Xlinker "$CLT/Frameworks" \
        -Xlinker -rpath -Xlinker "$CLT/usr/lib" "$@"
fi

log=$(mktemp "${TMPDIR:-/tmp}/scenery-test.XXXXXX") || exit 2
trap 'rm -f "$log"' EXIT INT TERM

swift test "$@" >"$log" 2>&1
rc=$?
cat "$log"

summary=$(grep -E 'Test run with [0-9]+ tests?' "$log" | tail -n 1)
count=$(printf '%s\n' "$summary" | sed -n 's/.*Test run with \([0-9][0-9]*\) test.*/\1/p')
if [ "$rc" -ne 0 ]; then
    echo "test.sh: swift test exited $rc" >&2
    exit 1
fi
if [ -z "$count" ] || [ "$count" -eq 0 ]; then
    echo "test.sh: no tests ran" >&2
    exit 1
fi
case "$summary" in
*passed*) ;;
*)
    echo "test.sh: the test run did not pass: $summary" >&2
    exit 1
    ;;
esac
echo "test.sh: $count tests passed"
