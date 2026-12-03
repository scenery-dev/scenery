#!/bin/sh
# smoke-app-vm.sh: stock-macOS smoke check for Scenery.app (runs on the test VM).
#
# Usage: sh smoke-app-vm.sh <path to Scenery.app or Scenery-*.dmg>
#
# POSIX sh and tools macOS ships only (hdiutil, ditto, xattr, open, pgrep, kill,
# find, ls, mktemp). Installs the app for the current user at
# ~/Applications/Scenery.app and leaves it there. Prints one PASS or FAIL line
# per check; exits 0 only if every check passed.
#
# The "nothing written" check compares the paths and, except under
# ~/Library/Application Support, the size and mtime of the AI-client and
# startup folders before and after launch. Application Support is compared by
# name only (its own top level, plus the top level of a Scenery folder inside
# it), because a running runner and Apple's own agents keep rewriting files
# there.
set -u

[ "$#" -eq 1 ] || { echo "usage: sh smoke-app-vm.sh <Scenery.app or .dmg>" >&2; exit 2; }
SRC=$1
APPSUP="$HOME/Library/Application Support"
APP="$HOME/Applications/Scenery.app"
fails=0
MNT=""
TMP=$(mktemp -d "${TMPDIR:-/tmp}/scenery-smoke.XXXXXX") || exit 2

pass() { echo "PASS $1"; }
fail() { echo "FAIL $1${2:+ ($2)}"; fails=$((fails + 1)); }
finish() {
    [ -z "$MNT" ] || hdiutil detach "$MNT" >/dev/null 2>&1
    rm -rf "$TMP"
    if [ "$fails" -eq 0 ]; then echo "ALL PASS"; exit 0; else echo "$fails FAILED"; exit 1; fi
}

# 1. mount (if a dmg) and install for this user
case "$SRC" in
    *.dmg)
        MNT="$TMP/mnt"; mkdir "$MNT"
        if hdiutil attach -nobrowse -readonly -mountpoint "$MNT" "$SRC" >/dev/null 2>&1; then
            pass "mount dmg"; SRCAPP="$MNT/Scenery.app"
        else
            MNT=""; fail "mount dmg"; finish
        fi ;;
    *) SRCAPP=$SRC ;;
esac
[ -d "$SRCAPP/Contents" ] || { fail "find app" "$SRCAPP"; finish; }
mkdir -p "$HOME/Applications"
if [ -e "$APP" ]; then
    # Only a previous copy of this smoke check is replaced.
    [ -f "$APP/Contents/Info.plist" ] || { fail "install app" "$APP exists and is not an app"; finish; }
    rm -rf "$APP"
fi
if ditto "$SRCAPP" "$APP"; then
    xattr -dr com.apple.quarantine "$APP" 2>/dev/null
    pass "install to ~/Applications"
else
    fail "install to ~/Applications"; finish
fi

# 2. the bundled helper runs
out=$("$APP/Contents/MacOS/scenery" inventory --json 2>"$TMP/inv.err"); rc=$?
if [ "$rc" -eq 0 ]; then pass "helper inventory exit 0"; else fail "helper inventory exit 0" "exit $rc"; fi
case "$out" in
    *'"schema": 1'*) pass "helper inventory schema 1" ;;
    *) fail "helper inventory schema 1" ;;
esac

# 3. before-snapshot
snap() { # output file
    {
        for d in "$HOME/.claude" "$HOME/.agents" "$HOME/.cursor" "$HOME/.codex" "$HOME/.gemini" \
                 "$HOME/Library/LaunchAgents" "$HOME/Scenery-restored"; do
            [ -e "$d" ] || continue
            find "$d" -print | while IFS= read -r p; do ls -ldT "$p" 2>/dev/null; done
        done
        [ -e "$HOME/.claude.json" ] && ls -ldT "$HOME/.claude.json"
        if [ -d "$APPSUP" ]; then
            find "$APPSUP" -maxdepth 1 ! -name dev.scenery.mac ! -path "$APPSUP" -print
            [ -d "$APPSUP/Scenery" ] && find "$APPSUP/Scenery" -maxdepth 1 -print
        fi
    } 2>/dev/null | sort >"$1"
}
snap "$TMP/before"
APPDIR_EXISTED=0; [ -e "$APPSUP/dev.scenery.mac" ] && APPDIR_EXISTED=1
SCN_EXISTED=0; [ -e "$APPSUP/Scenery" ] && SCN_EXISTED=1
PLIST_EXISTED=0; [ -e "$HOME/Library/LaunchAgents/com.scenery.agent.plist" ] && PLIST_EXISTED=1
pass "before-snapshot ($(wc -l <"$TMP/before" | tr -d ' ') entries)"

# 4. launch, find the process, wait, quit
if pgrep -x SceneryApp >/dev/null 2>&1; then
    fail "launch" "SceneryApp was already running; quit it first"; finish
fi
if open -a "$APP" 2>"$TMP/open.err"; then
    n=0; found=0
    while [ "$n" -lt 15 ]; do
        if pgrep -x SceneryApp >/dev/null 2>&1; then found=1; break; fi
        sleep 1; n=$((n + 1))
    done
    if [ "$found" -eq 1 ]; then
        pass "app process started"
        sleep 5
        if pgrep -x SceneryApp >/dev/null 2>&1; then pass "app still running after 5 s"; else fail "app still running after 5 s"; fi
        for pid in $(pgrep -x SceneryApp); do kill "$pid" 2>/dev/null; done
        n=0
        while [ "$n" -lt 10 ] && pgrep -x SceneryApp >/dev/null 2>&1; do sleep 1; n=$((n + 1)); done
        if pgrep -x SceneryApp >/dev/null 2>&1; then fail "app quit"; else pass "app quit"; fi
    else
        fail "app process started" "no SceneryApp within 15 s"
    fi
else
    fail "launch" "open -a failed: $(tr '\n' ' ' <"$TMP/open.err")"
fi

# 5. launch wrote nothing
snap "$TMP/after"
if cmp -s "$TMP/before" "$TMP/after"; then pass "snapshot unchanged"; else
    fail "snapshot unchanged"; diff "$TMP/before" "$TMP/after" | head -20
fi
if [ "$APPDIR_EXISTED" -eq 0 ] && [ -e "$APPSUP/dev.scenery.mac" ]; then
    fail "no dev.scenery.mac folder created"
    # We created it in this run, so put the VM back as we found it.
    rm -rf "$APPSUP/dev.scenery.mac"
else pass "no dev.scenery.mac folder created"; fi
if [ "$SCN_EXISTED" -eq 0 ] && [ -e "$APPSUP/Scenery" ]; then fail "no Application Support/Scenery created"; else pass "no Application Support/Scenery created"; fi
if [ "$PLIST_EXISTED" -eq 0 ] && [ -e "$HOME/Library/LaunchAgents/com.scenery.agent.plist" ]; then fail "no LaunchAgent plist created"; else pass "no LaunchAgent plist created"; fi

# 6. detach (the copied app stays for manual testing)
finish
