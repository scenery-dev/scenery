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
# One job at a time: a lock folder on the box (C:\scenery-session\lock) is
# taken before the job is written and removed on exit, timeout or interrupt.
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

# shellcheck disable=SC2016  # remote PowerShell is intentionally single-quoted
R_BEGIN='<# scn:begin #> $ErrorActionPreference="Stop"; $s="C:\scenery-session"; $l="$s\lock";
if (Test-Path $l) { $age = ((Get-Date) - (Get-Item $l).LastWriteTime).TotalSeconds;
  if ($age -lt ('"$TIMEOUT"' + 120)) { [Console]::Error.WriteLine("a job is already running"); exit 75 };
  Remove-Item -Recurse -Force $l };
try { New-Item -ItemType Directory -Path $l | Out-Null } catch { [Console]::Error.WriteLine("a job is already running"); exit 75 };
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
# shellcheck disable=SC2016
R_STOP='<# scn:stop #> Stop-ScheduledTask -TaskName ScenerySession -ErrorAction SilentlyContinue; exit 0'
# shellcheck disable=SC2016
R_CLEANUP='<# scn:cleanup #> Remove-Item -Force -ErrorAction SilentlyContinue "C:\scenery-session\secret\code";
Remove-Item -Recurse -Force -ErrorAction SilentlyContinue "C:\scenery-session\lock"; exit 0'

LOCKED=0
STOP=0
# shellcheck disable=SC2329  # runs from the EXIT trap
cleanup() {
  local rc=$?
  trap - EXIT INT TERM
  if [ "$LOCKED" = 1 ]; then
    if [ "$STOP" = 1 ]; then rsh "$R_STOP" < /dev/null > /dev/null 2>&1; fi
    if ! rsh "$R_CLEANUP" < /dev/null > /dev/null 2>&1; then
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
  line=$(rsh "$R_POLL" < /dev/null 2>/dev/null | tr -d '\r')
  if [ "${PIPESTATUS[0]}" != 0 ]; then
    FAILS=$((FAILS + 1))
    [ "$FAILS" -lt 3 ] || infra "ssh to Administrator@$HOST keeps failing while waiting for the job"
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
  ''|*[!0-9]*) infra "out\\done is missing a numeric exit code (got '$DONE')" ;;
esac
if [ "${#DONE}" -gt 9 ] || [ "$((10#$DONE))" -gt 255 ]; then
  echo "win-session: job exit code $DONE is above 255; exiting 1" >&2
  exit 1
fi
exit "$((10#$DONE))"
