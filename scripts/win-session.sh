#!/usr/bin/env bash
# win-session.sh: run a command in the Windows test user's desktop session on
# the build box (scenery-wintest), through the box's scheduled task
# ScenerySession (runs as the standard user scntest in its interactive session).
#
# Usage:
#   scripts/win-session.sh run [--timeout <s>] -- <PowerShell command>
#   scripts/win-session.sh pair [--timeout <s>]
#
#   run   writes the command to C:\scenery-session\job.ps1, clears out\, starts
#         the task, waits up to --timeout (default 600) for out\done, prints
#         out\job.log and exits with the job's exit code.
#   pair  reads a pairing code (hidden, `read -s`), then pairs the runner to
#         dev: scenery.exe auth pair --registry-url https://dev.scenery.dev.
#         The code reaches the box only on ssh stdin (C:\scenery-session\secret\code);
#         it is in no argument list, job file or log, and the file is always removed.
#
# Exit codes: the job's own code; 124 timeout; 125 ssh failed, host not found,
# or out\done missing/non-numeric; 126 another job is already running; 2 usage.
# A job code above 255 is reported as 1 (with a message).
#
# HOST, KEY and ssh options are the same as win-check.sh: SCENERY_WIN_HOST (ip
# or name), else the public IP of the running instance tagged
# Name=scenery-wintest (us-east-2; AWS_REGION overrides); Administrator with
# ~/.ssh/vh_home.pem (SCENERY_WIN_KEY overrides). SCENERY_WIN_POLL sets the
# seconds between checks for out\done (default 2).
#
# Every remote command is fixed text; the job text and the code go over stdin.
# Job text should be ASCII (the box reads stdin with its console code page).
# One job at a time: a lock folder on the box (C:\scenery-session\lock) holds
# this run's random token and its deadline (box clock, --timeout + 120 s). A new
# run is refused (126) while that deadline has not passed or the ScenerySession
# task is Running; a lock past its deadline with the task idle is taken over.
# On exit, timeout or interrupt the lock is removed only if the token is ours.
set +x   # the pairing code must never be traceable
set -u

MODE="${1:-}"
case "$MODE" in
  run|pair) shift ;;
  -h|--help) sed -n 2,26p "$0"; exit 0 ;;
  *) echo "usage: $0 run [--timeout <s>] -- <PowerShell command> | $0 pair [--timeout <s>]" >&2; exit 2 ;;
esac

TIMEOUT=600
if [ "${1:-}" = "--timeout" ]; then
  TIMEOUT="${2:-}"
  shift; [ $# -gt 0 ] && shift
fi
case "$TIMEOUT" in
  ''|*[!0-9]*) echo "--timeout needs a whole number of seconds" >&2; exit 2 ;;
esac
[ "$TIMEOUT" -gt 0 ] || { echo "--timeout must be greater than 0" >&2; exit 2; }

JOB=""
if [ "$MODE" = run ]; then
  [ "${1:-}" = "--" ] && shift
  [ $# -gt 0 ] || { echo "usage: $0 run [--timeout <s>] -- <PowerShell command>" >&2; exit 2; }
  JOB="$*"
else
  [ $# -eq 0 ] || { echo "usage: $0 pair [--timeout <s>]" >&2; exit 2; }
  # The job reads the code from the file the Mac writes over stdin, then deletes
  # the file. The code itself is not in this text.
  # shellcheck disable=SC2016
  JOB='$ErrorActionPreference = "Stop"
$f = "C:\scenery-session\secret\code"
try { $env:SCN_PAIR_CODE = (Get-Content -Raw -Path $f).Trim() } finally { Remove-Item -Force -Path $f -ErrorAction SilentlyContinue }
scenery.exe auth pair --registry-url https://dev.scenery.dev
exit $LASTEXITCODE'
fi

KEY="${SCENERY_WIN_KEY:-$HOME/.ssh/vh_home.pem}"
HOST="${SCENERY_WIN_HOST:-}"
POLL="${SCENERY_WIN_POLL:-2}"
if [ -z "$HOST" ]; then
  read -r STATE HOST < <(aws ec2 describe-instances --region "${AWS_REGION:-us-east-2}" \
    --filters "Name=tag:Name,Values=scenery-wintest" "Name=instance-state-name,Values=pending,running,stopping,stopped" \
    --query 'Reservations[0].Instances[0].[State.Name,PublicIpAddress]' --output text 2>/dev/null || true) || true
  if [ -z "${STATE:-}" ] || [ "$STATE" = "None" ]; then
    echo "no scenery-wintest instance found (AWS credentials? \`aws login\`), or set SCENERY_WIN_HOST" >&2
    exit 125
  fi
  if [ "$STATE" != "running" ] || [ -z "$HOST" ] || [ "$HOST" = "None" ]; then
    echo "scenery-wintest is $STATE: run \`./devbox.sh start win\` in scenery-backend/" >&2
    exit 125
  fi
fi

# Reads the remote command's stdin from this function's stdin.
rsh() {
  ssh -o BatchMode=yes -o StrictHostKeyChecking=accept-new -o HostKeyAlias=scenery-wintest \
    -o ConnectTimeout=15 -i "$KEY" "Administrator@$HOST" "$1"
}
# send <text> <remote command>: text goes over stdin, never in an argument.
send() {
  printf '%s' "$1" | rsh "$2"
  return "${PIPESTATUS[1]}"
}

TOKEN=$(od -An -N12 -tx1 /dev/urandom | tr -d ' \n')
case "$TOKEN" in
  ''|*[!0-9a-f]*) echo "win-session: could not make a lock token" >&2; exit 125 ;;
esac

# shellcheck disable=SC2016  # remote PowerShell is intentionally single-quoted
R_BEGIN='<# scn:begin #> $tok="'"$TOKEN"'"; $ttl='"$((TIMEOUT + 120))"'; $ErrorActionPreference="Stop";
$s="C:\scenery-session"; $l="$s\lock"; $o="$l\owner";
if (-not (Test-Path $s)) { [Console]::Error.WriteLine("C:\scenery-session is missing"); exit 77 };
$now = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds();
$running = ((Get-ScheduledTask -TaskName ScenerySession).State -eq "Running");
if (Test-Path $l) {
  $exp = 0; if (Test-Path $o) { $p = (Get-Content -Raw -Path $o).Trim().Split(" "); if ($p.Count -ge 2) { $exp = [long]$p[1] } };
  if ($running -or ($exp -gt $now)) { [Console]::Error.WriteLine("a job is already running"); exit 75 };
  Remove-Item -Recurse -Force $l
} elseif ($running) { [Console]::Error.WriteLine("a job is already running"); exit 75 };
try { New-Item -ItemType Directory -Path $l | Out-Null } catch {
  if (Test-Path $l) { [Console]::Error.WriteLine("a job is already running"); exit 75 };
  [Console]::Error.WriteLine("could not create the lock: " + $_.Exception.Message); exit 77 };
Set-Content -Path $o -Value ("$tok " + ($now + $ttl)) -Encoding ASCII;
Remove-Item -Force -ErrorAction SilentlyContinue "$s\secret\code";
$job = [Console]::In.ReadToEnd();
if (Test-Path "$s\out") { Remove-Item -Recurse -Force "$s\out" };
New-Item -ItemType Directory -Force -Path "$s\out" | Out-Null;
if (Test-Path "$s\out\done") { [Console]::Error.WriteLine("could not clear out\done"); exit 76 };
Set-Content -Path "$s\job.ps1" -Value $job -Encoding UTF8; exit 0'
# shellcheck disable=SC2016
R_SECRET='<# scn:secret #> $ErrorActionPreference="Stop"; $c = [Console]::In.ReadToEnd().Trim();
Set-Content -Path "C:\scenery-session\secret\code" -Value $c -NoNewline -Encoding ASCII; exit 0'
# shellcheck disable=SC2016
R_START='<# scn:start #> $ErrorActionPreference="Stop"; Start-ScheduledTask -TaskName ScenerySession; exit 0'
# shellcheck disable=SC2016
R_POLL='<# scn:poll #> $f = "C:\scenery-session\out\done";
if (Test-Path $f) { "DONE:" + ([string](Get-Content -Raw -Path $f)).Trim() } else { "PENDING" }; exit 0'
# shellcheck disable=SC2016
R_LOG='<# scn:log #> $f = "C:\scenery-session\out\job.log"; if (Test-Path $f) { Get-Content -Raw -Path $f }; exit 0'
# Removes the lock and the code file only if the lock holds our token; with
# $stop=1 it also stops the task first (same token check).
# shellcheck disable=SC2016,SC2329  # remote PowerShell; used from the EXIT trap
make_cleanup() {
  printf '%s' '<# scn:cleanup #> $tok="'"$TOKEN"'"; $stop='"$1"'; $l="C:\scenery-session\lock"; $o="$l\owner";
if ((Test-Path $o) -and ((Get-Content -Raw -Path $o).Trim().Split(" ")[0] -eq $tok)) {
  if ($stop -eq 1) { Stop-ScheduledTask -TaskName ScenerySession -ErrorAction SilentlyContinue };
  Remove-Item -Force -ErrorAction SilentlyContinue "C:\scenery-session\secret\code";
  Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $l }; exit 0'
}

LOCKED=0
STOP=0
# shellcheck disable=SC2329  # runs from the EXIT trap
cleanup() {
  local rc=$?
  trap - EXIT INT TERM
  if [ "$LOCKED" = 1 ]; then
    if ! rsh "$(make_cleanup "$STOP")" < /dev/null > /dev/null 2>&1; then
      echo "warning: could not remove the lock and code file on the box (C:\\scenery-session\\lock, secret\\code)" >&2
    fi
  fi
  exit "$rc"
}
trap cleanup EXIT
trap 'STOP=1; exit 130' INT TERM

infra() { echo "win-session: $1" >&2; exit 125; }

# Pair: read the code first, hidden, so nothing is touched on the box without it.
if [ "$MODE" = pair ]; then
  case $- in *x*) set +x ;; esac
  [ -t 0 ] && printf 'Pairing code: ' >&2
  IFS= read -r -s code
  [ -t 0 ] && printf '\n' >&2
  code="${code%$'\r'}"
  if [ -z "$code" ]; then
    echo "win-session: no pairing code given" >&2
    exit 2
  fi
fi

# 1. Take the lock, clear out\, write the job.
send "$JOB" "$R_BEGIN"
rc=$?
if [ "$rc" = 75 ]; then
  echo "win-session: another job is already running on the box; try again when it ends" >&2
  exit 126
fi
if [ "$rc" = 77 ]; then
  infra "the box could not create the session lock (is C:\\scenery-session set up? see the message above)"
fi
# Any other result may have created the lock; cleanup only removes it if the token is ours.
LOCKED=1
[ "$rc" = 0 ] || infra "ssh to Administrator@$HOST failed or the box could not take the job (exit $rc)"

# 2. Pair: the code goes over stdin into secret\code, before the task starts.
if [ "$MODE" = pair ]; then
  send "$code" "$R_SECRET"
  rc=$?
  unset code
  [ "$rc" = 0 ] || infra "could not write the pairing code on the box (ssh exit $rc)"
fi

# 3. Start the task and wait for out\done.
rsh "$R_START" < /dev/null || infra "could not start the ScenerySession task (ssh exit $?)"

START=$SECONDS
FAILS=0
DONE=""
while :; do
  line=$(rsh "$R_POLL" < /dev/null 2>/dev/null)
  prc=$?
  line=${line//$'\r'/}
  if [ "$prc" != 0 ]; then
    FAILS=$((FAILS + 1))
    if [ "$FAILS" -ge 3 ]; then
      STOP=1
      infra "ssh to Administrator@$HOST keeps failing while waiting for the job (exit $prc); the job was stopped"
    fi
  else
    FAILS=0
    case "$line" in
      DONE:*) DONE="${line#DONE:}"; break ;;
    esac
  fi
  if [ $((SECONDS - START)) -ge "$TIMEOUT" ]; then
    STOP=1
    rsh "$R_LOG" < /dev/null | tr -d '\r'
    echo "win-session: timed out after ${TIMEOUT}s; the job was stopped" >&2
    exit 124
  fi
  sleep "$POLL"
done

# 4. Print the log, then exit with the job's code.
rsh "$R_LOG" < /dev/null | tr -d '\r'
[ "${PIPESTATUS[0]}" = 0 ] || echo "win-session: warning: could not read out\\job.log" >&2
case "$DONE" in
  -[0-9]*)
    case "${DONE#-}" in
      *[!0-9]*) infra "out\\done is missing a numeric exit code (got '$DONE')" ;;
    esac
    echo "win-session: job exit code $DONE (negative); exiting 1" >&2
    exit 1 ;;
esac
case "$DONE" in
  ''|*[!0-9]*) infra "out\\done is missing a numeric exit code (got '$DONE')" ;;
esac
if [ "${#DONE}" -gt 9 ] || [ "$((10#$DONE))" -gt 255 ]; then
  echo "win-session: job exit code $DONE is above 255; exiting 1" >&2
  exit 1
fi
exit "$((10#$DONE))"
