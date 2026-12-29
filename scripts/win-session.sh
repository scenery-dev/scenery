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
#         dev: <runner> auth pair --registry-url https://dev.scenery.dev, with
#         the code only in that child's SCN_PAIR_CODE and no input. <runner> is
#         SCENERY_WIN_RUNNER (default C:\Users\scntest\scenery-test\scenery.exe;
#         the runner is not on the test user's PATH). Default --timeout 120.
#         The code reaches the box only on ssh stdin (C:\scenery-session\secret\code);
#         it is in no argument list, job file or log, and the file is always removed.
#
# Every job starts with standard input set to NUL (a short preamble put before
# the job text in job.ps1): the task's console never gets input, so a command
# that reads stdin would otherwise wait forever (seen live with findstr). While
# it waits the script prints the elapsed time on stderr every
# SCENERY_WIN_PROGRESS seconds (default 30); on a timeout the box lists the
# command lines still running before it ends them. An interrupt (Ctrl-C, TERM,
# HUP) runs the cleanup with further interrupts ignored, so a second Ctrl-C
# cannot leave the lock, the code file or the job behind.
#
# Exit codes: the job's own code; 124 timeout; 125 ssh failed, host not found,
# out\done missing/non-numeric, an unsafe out\ or a job that could not be
# ended; 126 another job is already running; 2 usage.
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
# run is refused (126) while that deadline has not passed (a lock folder with no
# owner file yet counts as live for 60 s); a lock past its deadline is taken over.
# On exit, timeout or interrupt the lock is removed only if the token is ours.
#
# The job's processes: Stop-ScheduledTask does not end them (seen live: PING.EXE
# and the job's powershell.exe outlived it). The job is the powershell.exe owned
# by the task's own user (its Principal.UserId, scntest) whose command line runs
# -File C:\scenery-session\run.ps1 (or the job.ps1 that run.ps1 starts, in case
# run.ps1 itself was already ended), plus every descendant of those owned by the
# same user, found by ParentProcessId (a child younger than its parent only, so a
# reused id is not followed). Nothing is ever matched by process name alone, so
# the test user's desktop shell and anything it started at logon survive.
# Only a live tree is ended: a process the job started detached (Start-Process)
# whose parent has already exited is no longer in the tree and is left running.
# - A run whose job did not finish (timeout, interrupt, ssh failure, unsafe out\)
#   ends that tree, stops the task and checks no job process is left before it
#   releases the lock; if one survives, the lock is kept and the run exits 125.
# - A job that finished (out\done read) is never killed; cleanup only waits up to
#   5 s for run.ps1 to exit before it releases the lock.
# - Begin, holding no live lock, ends a leftover job tree (one started by hand,
#   or by a run that died) and says so in one line on stderr, then goes on; it
#   exits 125 if the leftover cannot be ended. Under a live lock it refuses (126).
set +x   # the pairing code must never be traceable
set -u

MODE="${1:-}"
case "$MODE" in
  run|pair) shift ;;
  -h|--help) awk 'NR > 1 && /^set \+x/ { exit } NR > 1' "$0"; exit 0 ;;
  *) echo "usage: $0 run [--timeout <s>] -- <PowerShell command> | $0 pair [--timeout <s>]" >&2; exit 2 ;;
esac

TIMEOUT=600
[ "$MODE" = pair ] && TIMEOUT=120   # pairing takes seconds
if [ "${1:-}" = "--timeout" ]; then
  TIMEOUT="${2:-}"
  shift; [ $# -gt 0 ] && shift
fi
case "$TIMEOUT" in
  ''|*[!0-9]*) echo "--timeout needs a whole number of seconds" >&2; exit 2 ;;
esac
[ "$TIMEOUT" -gt 0 ] || { echo "--timeout must be greater than 0" >&2; exit 2; }

JOB=""
START_NOW=1   # run: begin starts the task itself (one ssh call less)
if [ "$MODE" = run ]; then
  [ "${1:-}" = "--" ] && shift
  [ $# -gt 0 ] || { echo "usage: $0 run [--timeout <s>] -- <PowerShell command>" >&2; exit 2; }
  JOB="$*"
else
  [ $# -eq 0 ] || { echo "usage: $0 pair [--timeout <s>]" >&2; exit 2; }
  START_NOW=0   # pair: the task starts only after the code is on the box
  # The job reads the code from the file the Mac writes over stdin, then deletes
  # the file. The code itself is not in this text.
  # shellcheck disable=SC2016
  RUNNER="${SCENERY_WIN_RUNNER:-C:\Users\scntest\scenery-test\scenery.exe}"
  case "$RUNNER" in
    [A-Za-z]:\\*.exe) ;;
    *) echo "SCENERY_WIN_RUNNER must be an absolute Windows path to an .exe" >&2; exit 2 ;;
  esac
  # LC_ALL=C: ranges like a-z then mean ASCII only, in every locale.
  runner_chars_ok() {
    local LC_ALL=C
    case "${RUNNER#?:}" in *[!A-Za-z0-9_.\\\ -]*) return 1 ;; esac
  }
  runner_chars_ok || { echo "SCENERY_WIN_RUNNER may hold only ASCII letters, digits, space, _ . - and \\" >&2; exit 2; }
  # Around the runner call the job uses Continue and merges the runner's stderr
  # (its log and WARN lines) into the output as plain text, so no stderr line can
  # end the job or change its exit code, which comes from $LASTEXITCODE right
  # after the call. The finally still removes SCN_PAIR_CODE.
  # shellcheck disable=SC2016
  JOB='$ErrorActionPreference = "Stop"
$exe = "'"$RUNNER"'"
$f = "C:\scenery-session\secret\code"
try { $env:SCN_PAIR_CODE = (Get-Content -Raw -Path $f).Trim() } finally { Remove-Item -Force -Path $f -ErrorAction SilentlyContinue }
if (-not (Test-Path -LiteralPath $exe)) { Remove-Item Env:SCN_PAIR_CODE -ErrorAction SilentlyContinue; [Console]::Error.WriteLine("win-session: no runner at $exe; set SCENERY_WIN_RUNNER"); exit 2 }
$rc = 1
try { $ErrorActionPreference = "Continue"; $null | & $exe auth pair --registry-url https://dev.scenery.dev 2>&1 | ForEach-Object { "$_" }; $rc = if ($null -eq $LASTEXITCODE) { 1 } else { $LASTEXITCODE } }
finally { $ErrorActionPreference = "Stop"; Remove-Item Env:SCN_PAIR_CODE -ErrorAction SilentlyContinue }
exit $rc'
fi
# Put before every job: standard input becomes NUL for the job's powershell and
# everything it starts (findstr, cmd /c set /p and [Console]::In see end of
# input at once), so nothing can wait for a key nobody presses. Read-Host reads
# the console itself, so it is replaced by a function that fails at once. Other
# direct console reads ($Host.UI) still wait; the progress lines and the timeout
# show them. A failure here is reported and the job still runs. It leaves
# $ErrorActionPreference alone, so a run job's native stderr is no failure
# unless the job itself sets Stop.
# shellcheck disable=SC2016
NOINPUT='try { Add-Type -Namespace ScnSession -Name NoInput -MemberDefinition @"
[System.Runtime.InteropServices.DllImport("kernel32.dll", SetLastError = true, CharSet = System.Runtime.InteropServices.CharSet.Unicode)]
public static extern System.IntPtr CreateFileW(string name, uint access, uint share, System.IntPtr sa, uint disposition, uint flags, System.IntPtr template);
[System.Runtime.InteropServices.DllImport("kernel32.dll", SetLastError = true)]
public static extern bool SetStdHandle(int which, System.IntPtr handle);
"@
  $scnNul = [ScnSession.NoInput]::CreateFileW("NUL", [uint32]2147483648, 3, [IntPtr]::Zero, 3, 0, [IntPtr]::Zero)
  if (-not [ScnSession.NoInput]::SetStdHandle(-10, $scnNul)) { throw "SetStdHandle failed" }
  [Console]::SetIn([IO.TextReader]::Null) } catch { [Console]::Error.WriteLine("win-session: could not give the job an empty input: " + $_.Exception.Message) }
function global:Read-Host { throw "win-session: this job runs with no input, so Read-Host cannot be answered" }
'
JOB="$NOINPUT$JOB"

KEY="${SCENERY_WIN_KEY:-$HOME/.ssh/vh_home.pem}"
HOST="${SCENERY_WIN_HOST:-}"
POLL="${SCENERY_WIN_POLL:-2}"
PROGRESS="${SCENERY_WIN_PROGRESS:-30}"
case "$PROGRESS" in ''|*[!0-9]*|0) PROGRESS=30 ;; esac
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

# PowerShell helpers sent with every command that touches a path the test user can
# write (out\, secret\): Administrator never follows or recurses through a link there.
# shellcheck disable=SC2016
PS_LINK='function Test-Link($p) { $i = Get-Item -Force -LiteralPath $p -ErrorAction SilentlyContinue; if ($null -eq $i) { return $false }; return [bool]($i.Attributes -band [IO.FileAttributes]::ReparsePoint) };
function Test-Plain($p) { $i = Get-Item -Force -LiteralPath $p -ErrorAction SilentlyContinue; return (($null -ne $i) -and (-not $i.PSIsContainer) -and (-not ($i.Attributes -band [IO.FileAttributes]::ReparsePoint))) };'
# Get-JobTree lists the job's processes (see the header), oldest first, so run.ps1
# is ended before its children and never writes out\done afterwards. Stop-JobTree
# ends them (each only if its start time still matches, so a reused id is not
# hit), repeats while new children appear, and answers whether none is left.
# shellcheck disable=SC2016
PS_JOB='function Test-JobRoot($p) { return (($p.Name -eq "powershell.exe") -and ([string]$p.CommandLine -match "(?i)\s-File\s+\W?C:\\scenery-session\\(run|job)\.ps1(\W|\z)")) };
function Get-JobTree { $u = [string](Get-ScheduledTask -TaskName ScenerySession).Principal.UserId; $u = $u.Split([char]92)[-1];
  if (-not $u) { throw "the ScenerySession task names no user" };
  $all = @(Get-CimInstance -ClassName Win32_Process); $set = @{};
  $own = { param($p) try { $r = Invoke-CimMethod -InputObject $p -MethodName GetOwner -ErrorAction Stop; (($r.ReturnValue -eq 0) -and ($r.User -eq $u) -and ($r.Domain -eq $env:COMPUTERNAME)) } catch { $false } };
  foreach ($p in $all) { if ((Test-JobRoot $p) -and (& $own $p)) { $set[[int]$p.ProcessId] = $p } };
  do { $more = $false; foreach ($p in $all) { $id = [int]$p.ProcessId; $pp = [int]$p.ParentProcessId;
    if ((-not $set.ContainsKey($id)) -and $set.ContainsKey($pp) -and ($p.CreationDate -ge $set[$pp].CreationDate) -and (& $own $p)) { $set[$id] = $p; $more = $true } } } while ($more);
  return @($set.Values | Sort-Object CreationDate) };
function Stop-JobTree { for ($i = 0; $i -lt 6; $i++) { $t = @(Get-JobTree); if ($t.Count -eq 0) { return $true };
    foreach ($p in $t) { try { $h = [Diagnostics.Process]::GetProcessById([int]$p.ProcessId); if ([math]::Abs(($h.StartTime - $p.CreationDate).TotalSeconds) -lt 2) { $h.Kill() } } catch { } };
    Start-Sleep -Milliseconds 500 };
  return (@(Get-JobTree).Count -eq 0) };'
# shellcheck disable=SC2016  # remote PowerShell is intentionally single-quoted
R_BEGIN='<# scn:begin #> '"$PS_LINK $PS_JOB"' $tok="'"$TOKEN"'"; $ttl='"$((TIMEOUT + 120))"'; $start='"$START_NOW"'; $ErrorActionPreference="Stop";
$s="C:\scenery-session"; $l="$s\lock"; $o="$l\owner";
if (-not (Test-Path -LiteralPath $s)) { [Console]::Error.WriteLine("C:\scenery-session is missing"); exit 77 };
$now = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds();
if (Test-Path -LiteralPath $l) {
  $exp = ([DateTimeOffset](Get-Item -Force -LiteralPath $l).CreationTimeUtc).ToUnixTimeSeconds() + 60;
  if (Test-Path -LiteralPath $o) { $exp = 0; $p = (Get-Content -Raw -LiteralPath $o).Trim().Split(" "); if ($p.Count -ge 2) { $exp = [long]$p[1] } };
  if ($exp -gt $now) { [Console]::Error.WriteLine("a job is already running"); exit 75 };
  Remove-Item -Force -LiteralPath $o -ErrorAction SilentlyContinue; Remove-Item -Force -LiteralPath $l
};
try { New-Item -ItemType Directory -Path $l | Out-Null } catch {
  if (Test-Path -LiteralPath $l) { [Console]::Error.WriteLine("a job is already running"); exit 75 };
  [Console]::Error.WriteLine("could not create the lock: " + $_.Exception.Message); exit 77 };
Set-Content -LiteralPath $o -Value ("$tok " + ($now + $ttl)) -Encoding ASCII;
$left = @(); try { $left = @(Get-JobTree) } catch { [Console]::Error.WriteLine("win-session: could not list the job processes: " + $_.Exception.Message); Remove-Item -Force -LiteralPath $o; Remove-Item -Force -LiteralPath $l; exit 79 };
if (($left.Count -gt 0) -or ((Get-ScheduledTask -TaskName ScenerySession).State -eq "Running")) {
  $ids = ($left | ForEach-Object { $_.ProcessId }) -join " "; $gone = Stop-JobTree; Stop-ScheduledTask -TaskName ScenerySession -ErrorAction SilentlyContinue;
  if (-not $gone -or (@(Get-JobTree).Count -gt 0)) { [Console]::Error.WriteLine("win-session: a leftover job (process ids $ids) could not be ended"); Remove-Item -Force -LiteralPath $o; Remove-Item -Force -LiteralPath $l; exit 79 };
  [Console]::Error.WriteLine("win-session: ended a leftover job on the box that no run held a lock for (process ids $ids)") };
foreach ($f in @("$s\secret\code")) { if (Test-Path -LiteralPath $f) { Remove-Item -Force -LiteralPath $f -ErrorAction SilentlyContinue } };
$job = [Console]::In.ReadToEnd();
$out = "$s\out";
if (-not (Test-Path -LiteralPath $out) -or (Test-Link $out) -or -not (Get-Item -Force -LiteralPath $out).PSIsContainer) { [Console]::Error.WriteLine("out is missing, a link or not a folder; refusing"); exit 78 };
foreach ($n in @("done", "job.log")) { $f = "$out\$n";
  if (Test-Path -LiteralPath $f) { if (-not (Test-Plain $f)) { [Console]::Error.WriteLine("out\$n is a link or a folder; refusing"); exit 78 };
    Remove-Item -Force -LiteralPath $f } };
if (Test-Path -LiteralPath "$out\done") { [Console]::Error.WriteLine("could not clear out\done"); exit 76 };
if (Test-Link "$s\job.ps1") { [Console]::Error.WriteLine("job.ps1 is a link; refusing"); exit 78 };
Set-Content -LiteralPath "$s\job.ps1" -Value $job -Encoding UTF8;
if ($start -eq 1) { try { Start-ScheduledTask -TaskName ScenerySession } catch { [Console]::Error.WriteLine("could not start ScenerySession: " + $_.Exception.Message); exit 80 } }; exit 0'
# shellcheck disable=SC2016
R_SECRET='<# scn:secret #> '"$PS_LINK"' $tok="'"$TOKEN"'"; $ErrorActionPreference="Stop"; $c = [Console]::In.ReadToEnd().Trim();
$o = "C:\scenery-session\lock\owner"; if (-not ((Test-Path -LiteralPath $o) -and ((Get-Content -Raw -LiteralPath $o).Trim().Split(" ")[0] -eq $tok))) { [Console]::Error.WriteLine("the session lock is not ours; the code was not written"); exit 82 };
$d = "C:\scenery-session\secret"; $f = "$d\code";
if ((Test-Link $d) -or (Test-Link $f)) { [Console]::Error.WriteLine("secret or secret\code is a link; refusing"); exit 78 };
Set-Content -LiteralPath $f -Value $c -NoNewline -Encoding ASCII; exit 0'
# shellcheck disable=SC2016
R_START='<# scn:start #> $ErrorActionPreference="Stop"; Start-ScheduledTask -TaskName ScenerySession; exit 0'
# shellcheck disable=SC2016
R_POLL='<# scn:poll #> '"$PS_LINK"' $o = "C:\scenery-session\out"; $f = "$o\done";
if ((Test-Link $o) -or (Test-Link $f)) { "UNSAFE" } elseif (Test-Path -LiteralPath $f) { if (Test-Plain $f) { "DONE:" + ([string](Get-Content -Raw -LiteralPath $f)).Trim() } else { "UNSAFE" } } else { "PENDING" }; exit 0'
# Cleanup, only if the lock holds our token (else exit 82, nothing touched).
# make_cleanup <stop> <log>: with stop=1 (the job did not finish) it ends the job
# tree and stops the task, then checks no job process is left; if one is, the
# lock is kept and it exits 79. With stop=0 it only waits up to 5 s for run.ps1
# to exit. With log=1 it then prints out\job.log (refusing a link: exit 78),
# before the lock goes, so no next run can clear out\ meanwhile. Last it removes
# secret\code and, unless kept, the lock.
# shellcheck disable=SC2016,SC2329  # remote PowerShell; used from the EXIT trap
make_cleanup() {
  printf '%s' '<# scn:cleanup #> '"$PS_LINK $PS_JOB"' $tok="'"$TOKEN"'"; $stop='"$1"'; $log='"$2"'; $rc = 0; $l="C:\scenery-session\lock"; $o="$l\owner";
if (-not ((Test-Path -LiteralPath $o) -and ((Get-Content -Raw -LiteralPath $o).Trim().Split(" ")[0] -eq $tok))) { exit 82 };
if ($stop -eq 1) { $gone = $false;
  try { $said = 0; $tree = @(Get-JobTree); foreach ($p in $tree) { $c = [string]$p.CommandLine; if (($p.Name -ne "conhost.exe") -and -not (Test-JobRoot $p)) { if ($c.Length -gt 300) { $c = $c.Substring(0, 300) + "..." }; [Console]::Error.WriteLine("win-session: still running: " + $c); $said++ } };
    if (($said -eq 0) -and ($tree.Count -gt 0)) { [Console]::Error.WriteLine("win-session: still running: only the job PowerShell itself (no child process)") } } catch { };
  try { $gone = Stop-JobTree } catch { };
  Stop-ScheduledTask -TaskName ScenerySession -ErrorAction SilentlyContinue;
  try { if (@(Get-JobTree).Count -gt 0) { $gone = $false } } catch { $gone = $false };
  if (-not $gone) { [Console]::Error.WriteLine("win-session: the job on the box could not be ended; the lock C:\scenery-session\lock was kept"); $rc = 79 } }
else { for ($i = 0; $i -lt 10; $i++) { try { if (@(Get-JobTree).Count -eq 0) { break } } catch { break }; Start-Sleep -Milliseconds 500 } };
if ($log -eq 1) { $d = "C:\scenery-session\out"; $f = "$d\job.log";
  if ((Test-Link $d) -or ((Test-Path -LiteralPath $f) -and -not (Test-Plain $f))) { [Console]::Error.WriteLine("out\job.log is a link or a folder; refusing to read it"); if ($rc -eq 0) { $rc = 78 } }
  elseif (Test-Path -LiteralPath $f) { Get-Content -Raw -LiteralPath $f } };
Remove-Item -Force -ErrorAction SilentlyContinue -LiteralPath "C:\scenery-session\secret\code";
if ($rc -ne 79) { Remove-Item -Force -ErrorAction SilentlyContinue -LiteralPath $o; Remove-Item -Force -ErrorAction SilentlyContinue -LiteralPath $l }; exit $rc'
}

LOCKED=0
FINISHED=0   # 1 once out\done was read: from then on the job is never killed
# finish <stop> <log>: one ssh call running make_cleanup; with <log> 1 the job log
# goes to stdout without CR and without a leading UTF-8 BOM. Returns the box's code.
finish() {
  if [ "$2" = 1 ]; then
    rsh "$(make_cleanup "$1" 1)" < /dev/null | tr -d '\r' | LC_ALL=C sed $'1s/^\xef\xbb\xbf//'
    return "${PIPESTATUS[0]}"
  fi
  rsh "$(make_cleanup "$1" 0)" < /dev/null > /dev/null
}
# after_finish <code>: what a cleanup's code means; sets LOCKED=0 when the box is
# done with this run's lock (released, kept on purpose, or not ours).
after_finish() {
  case "$1" in
    0) LOCKED=0 ;;
    78) LOCKED=0; echo "win-session: warning: out\\job.log on the box is a link or a folder; not read" >&2 ;;
    79) LOCKED=0; return 79 ;;
    82) LOCKED=0; echo "win-session: warning: the lock on the box belongs to another run; left alone" >&2 ;;
    *) echo "win-session: warning: could not clean up on the box (ssh exit $1): C:\\scenery-session\\lock, secret\\code" >&2 ;;
  esac
  return 0
}
# shellcheck disable=SC2329  # runs from the EXIT trap
cleanup() {
  local rc=$? frc
  # Ignored, not reset: ssh inherits this, so a second Ctrl-C (or a closed
  # terminal) cannot cut the cleanup short and leave the lock or the code file.
  trap '' INT TERM HUP
  trap - EXIT
  if [ "$LOCKED" = 1 ]; then
    [ "$FINISHED" = 1 ] || echo "win-session: cleaning up on the box (ending the job, removing the lock and any code file); please wait" >&2
    finish "$((1 - FINISHED))" 0; frc=$?
    after_finish "$frc" || rc=125
  fi
  exit "$rc"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
trap 'exit 129' HUP
say() { echo "win-session: $1" >&2; }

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

# 1. Take the lock, end a leftover job, clear out\, write the job (run: and start it).
say "preparing the job on $HOST (each step over ssh takes a few seconds)"
# From here an interrupt runs the cleanup: begin may already have taken the lock
# on the box (the cleanup touches it only if it holds our token).
LOCKED=1
send "$JOB" "$R_BEGIN"
rc=$?
case "$rc" in 75|77|79) LOCKED=0 ;; esac
if [ "$rc" = 75 ]; then
  echo "win-session: another job is already running on the box; try again when it ends" >&2
  exit 126
fi
if [ "$rc" = 77 ]; then
  infra "the box could not create the session lock (is C:\\scenery-session set up? see the message above)"
fi
if [ "$rc" = 79 ]; then
  infra "a leftover job on the box could not be ended (see the message above); nothing was started"
fi
[ "$rc" = 80 ] && infra "could not start the ScenerySession task (see the message above)"
[ "$rc" = 0 ] || infra "ssh to Administrator@$HOST failed or the box could not take the job (exit $rc)"

# 2. Pair: the code goes over stdin into secret\code, then the task starts.
if [ "$MODE" = pair ]; then
  say "sending the pairing code over ssh"
  send "$code" "$R_SECRET"
  rc=$?
  unset code
  [ "$rc" = 0 ] || infra "could not write the pairing code on the box (ssh exit $rc)"
  rsh "$R_START" < /dev/null || infra "could not start the ScenerySession task (ssh exit $?)"
fi

# 3. Wait for out\done.
WHAT="the job"
[ "$MODE" = pair ] && WHAT="scenery.exe auth pair"
say "job started; waiting up to ${TIMEOUT}s for $WHAT to finish"
START=$SECONDS
LAST_SAID=0
FAILS=0
DONE=""
while :; do
  line=$(rsh "$R_POLL" < /dev/null 2>/dev/null)
  prc=$?
  line=${line//$'\r'/}
  if [ "$prc" != 0 ]; then
    FAILS=$((FAILS + 1))
    if [ "$FAILS" -ge 3 ]; then
      infra "ssh to Administrator@$HOST keeps failing while waiting for the job (exit $prc); the job was stopped"
    fi
  else
    FAILS=0
    case "$line" in
      DONE:*) DONE="${line#DONE:}"; FINISHED=1; break ;;
      UNSAFE) infra "out\\done or out\\ on the box is a link or a folder; refusing to read it" ;;
    esac
  fi
  if [ $((SECONDS - START)) -ge "$TIMEOUT" ]; then
    # End the job's whole tree, print what it logged, release the lock: one call.
    finish 1 1; frc=$?
    if ! after_finish "$frc"; then
      echo "win-session: timed out after ${TIMEOUT}s while running $WHAT, and the job could not be ended" >&2
      exit 125
    fi
    echo "win-session: timed out after ${TIMEOUT}s while running $WHAT; the job and its processes were ended" >&2
    exit 124
  fi
  if [ $((SECONDS - START - LAST_SAID)) -ge "$PROGRESS" ]; then
    LAST_SAID=$((SECONDS - START))
    say "waiting for the job: ${LAST_SAID}s of ${TIMEOUT}s"
  fi
  sleep "$POLL"
done

# 4. Print the log and release the lock (one call), then exit with the job's code.
finish 0 1; frc=$?
after_finish "$frc"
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
