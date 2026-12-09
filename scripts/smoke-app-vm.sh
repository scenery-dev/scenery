#!/bin/sh
# smoke-app-vm.sh: stock-macOS smoke check for Scenery.app (runs on the test VM).
#
# Usage: sh smoke-app-vm.sh <path to Scenery.app or Scenery-*.dmg>
#
# POSIX sh and tools macOS ships only (hdiutil, ditto, xattr, plutil, osascript,
# open, pgrep, kill, find, ls, mktemp). Installs the app for the current user at
# ~/Applications/Scenery.app and leaves it there. Prints one PASS or FAIL line
# per check; exits 0 only if every check passed.
#
# "Launch writes nothing": before and after one launch-and-quit, compare with
# full `ls -ldT` detail (size, mtime): ~/.claude, ~/.agents, ~/.cursor, ~/.codex,
# ~/.gemini, ~/.claude.json, ~/Library/LaunchAgents, ~/Scenery-restored,
# ~/Library/Application Support (every entry, and dev.scenery.mac in full if it
# exists), and the per-app folders macOS creates for a bundle id (Preferences,
# Caches, HTTPStorages, Saved Application State, WebKit, Logs, Cookies). Only the
# live runner files under Application Support/Scenery (state.db*, logs, lock and
# socket files) are left out, because a running runner creates and rewrites them. So is com.apple.sharedfilelist, which macOS rewrites on any app launch.
set -u

[ "$#" -eq 1 ] || { echo "usage: sh smoke-app-vm.sh <Scenery.app or .dmg>" >&2; exit 2; }
SRC=$1
LIB="$HOME/Library"
APPSUP="$LIB/Application Support"
APP="$HOME/Applications/Scenery.app"
BID=dev.scenery.mac
fails=0
MNT=""
TMP=$(mktemp -d "${TMPDIR:-/tmp}/scenery-smoke.XXXXXX") || exit 2

pass() { echo "PASS $1"; }
fail() { echo "FAIL $1${2:+ ($2)}"; fails=$((fails + 1)); }
detach_dmg() {
    [ -n "$MNT" ] || return 0
    if hdiutil detach "$MNT" >/dev/null 2>&1; then pass "detach dmg"; else fail "detach dmg" "hdiutil detach failed for $MNT"; fi
    MNT=""
}
cleanup() { detach_dmg; rm -rf "$TMP"; }
trap cleanup EXIT
trap 'exit 130' INT TERM HUP
finish() {
    detach_dmg
    if [ "$fails" -eq 0 ]; then echo "ALL PASS"; exit 0; else echo "$fails FAILED"; exit 1; fi
}

# 1. mount (if a dmg)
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

# Never touch a running app or a foreign bundle.
if pgrep -x SceneryApp >/dev/null 2>&1; then
    fail "install app" "SceneryApp is already running; quit it first"; finish
fi
mkdir -p "$HOME/Applications"
if [ -e "$APP" ]; then
    have=$(plutil -extract CFBundleIdentifier raw "$APP/Contents/Info.plist" 2>/dev/null || true)
    if [ "$have" != "$BID" ]; then
        fail "install app" "$APP exists and its bundle id is '$have', not $BID"; finish
    fi
    rm -rf "$APP"
fi
if ditto "$SRCAPP" "$APP"; then
    xattr -dr com.apple.quarantine "$APP" 2>/dev/null
    pass "install to ~/Applications"
else
    fail "install to ~/Applications"; finish
fi

# 2. before-snapshot (taken before anything runs)
live() { # name under Application Support/Scenery: volatile runner files
    case "$1" in
        state.db*|logs|*.lock|*.sock|*.sock.*|daemon.lock) return 0 ;;
    esac
    return 1
}
perapp() { # the folders macOS makes for a bundle id
    for p in "$LIB/Preferences/$BID"* "$LIB/Caches/$BID"* "$LIB/HTTPStorages/$BID"* \
             "$LIB/Saved Application State/$BID"* "$LIB/WebKit/$BID"* "$LIB/Logs/$BID"* \
             "$LIB/Cookies/$BID"* "$LIB/Containers/$BID"*; do
        [ -e "$p" ] && echo "$p"
    done
}
snap() { # output file
    {
        for d in "$HOME/.claude" "$HOME/.agents" "$HOME/.cursor" "$HOME/.codex" "$HOME/.gemini" \
                 "$LIB/LaunchAgents" "$HOME/Scenery-restored" "$APPSUP/$BID"; do
            [ -e "$d" ] || continue
            find "$d" -print | while IFS= read -r p; do ls -ldT "$p" 2>/dev/null; done
        done
        [ -e "$HOME/.claude.json" ] && ls -ldT "$HOME/.claude.json"
        perapp | while IFS= read -r d; do
            find "$d" -print | while IFS= read -r p; do ls -ldT "$p" 2>/dev/null; done
        done
        if [ -d "$APPSUP" ]; then
            find "$APPSUP" -maxdepth 1 ! -path "$APPSUP" ! -name "$BID" ! -name Scenery -print |
                while IFS= read -r p; do
                    # macOS itself records every app launch (Recent Items) here.
                    if [ "$(basename "$p")" = com.apple.sharedfilelist ]; then echo "$p"; else ls -ldT "$p" 2>/dev/null; fi
                done
            if [ -d "$APPSUP/Scenery" ]; then
                echo "$APPSUP/Scenery"
                find "$APPSUP/Scenery" -maxdepth 1 ! -path "$APPSUP/Scenery" -print |
                    while IFS= read -r p; do
                        live "$(basename "$p")" || ls -ldT "$p" 2>/dev/null
                    done
            fi
        fi
    } 2>/dev/null | sort >"$1"
}
exists() { [ -e "$1" ] && echo 1 || echo 0; }
snap "$TMP/before"
perapp >"$TMP/perapp.before"
APPDIR_EXISTED=$(exists "$APPSUP/$BID")
SCN_EXISTED=$(exists "$APPSUP/Scenery")
PLIST_EXISTED=$(exists "$LIB/LaunchAgents/dev.scenery.agent.plist")
pass "before-snapshot ($(wc -l <"$TMP/before" | tr -d ' ') entries)"
[ "$APPDIR_EXISTED" -eq 0 ] || echo "NOTE $APPSUP/$BID existed before; compared in full"
[ ! -s "$TMP/perapp.before" ] || { echo "NOTE these existed before and are compared in full:"; sed 's/^/NOTE   /' "$TMP/perapp.before"; }

# 3. the bundled helper runs
out=$("$APP/Contents/MacOS/scenery" inventory --json 2>"$TMP/inv.err"); rc=$?
if [ "$rc" -eq 0 ]; then pass "helper inventory exit 0"; else fail "helper inventory exit 0" "exit $rc"; fi
if printf '%s\n' "$out" | grep -Eq '"schema": *1([^0-9]|$)'; then pass "helper inventory schema 1"; else fail "helper inventory schema 1"; fi

# 4. launch, find the process, wait, quit the normal way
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
        osascript -e "tell application id \"$BID\" to quit" >"$TMP/quit.out" 2>&1
        n=0
        while [ "$n" -lt 8 ] && pgrep -x SceneryApp >/dev/null 2>&1; do sleep 1; n=$((n + 1)); done
        if pgrep -x SceneryApp >/dev/null 2>&1; then
            echo "NOTE normal quit did not end the app ($(tr '\n' ' ' <"$TMP/quit.out")); using kill"
            for pid in $(pgrep -x SceneryApp); do kill "$pid" 2>/dev/null; done
            n=0
            while [ "$n" -lt 10 ] && pgrep -x SceneryApp >/dev/null 2>&1; do sleep 1; n=$((n + 1)); done
            if pgrep -x SceneryApp >/dev/null 2>&1; then fail "app quit"; else pass "app quit (by kill)"; fi
        else
            pass "app quit (normal quit)"
        fi
    else
        fail "app process started" "no SceneryApp within 15 s"
    fi
else
    fail "launch" "open -a failed: $(tr '\n' ' ' <"$TMP/open.err")"
fi
sleep 2

# 5. launch and quit wrote nothing
snap "$TMP/after"
if cmp -s "$TMP/before" "$TMP/after"; then pass "snapshot unchanged"; else
    fail "snapshot unchanged"; diff "$TMP/before" "$TMP/after" | head -30
fi
perapp >"$TMP/perapp.after"
if cmp -s "$TMP/perapp.before" "$TMP/perapp.after"; then pass "no per-app files appeared (Preferences, Caches, HTTPStorages, Saved Application State, WebKit, Logs, Cookies)"; else
    fail "no per-app files appeared"; diff "$TMP/perapp.before" "$TMP/perapp.after"
    # Remove only what this run created.
    diff "$TMP/perapp.before" "$TMP/perapp.after" | sed -n 's/^> //p' | while IFS= read -r p; do rm -rf "$p"; done
fi
if [ "$APPDIR_EXISTED" -eq 0 ] && [ -e "$APPSUP/$BID" ]; then
    fail "no $BID folder created"; rm -rf "${APPSUP:?}/$BID"
else pass "no $BID folder created"; fi
if [ "$SCN_EXISTED" -eq 0 ] && [ -e "$APPSUP/Scenery" ]; then fail "no Application Support/Scenery created"; else pass "no Application Support/Scenery created"; fi
if [ "$PLIST_EXISTED" -eq 0 ] && [ -e "$LIB/LaunchAgents/dev.scenery.agent.plist" ]; then fail "no LaunchAgent plist created"; else pass "no LaunchAgent plist created"; fi

# 6. detach (the copied app stays for manual testing)
finish
