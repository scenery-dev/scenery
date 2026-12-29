#!/usr/bin/env bash
# test_win_session.sh: tests scripts/win-session.sh against a fake `ssh` (and a
# fake `aws`) placed first on PATH. Nothing here touches the network or AWS.
# The fake records every argument and all stdin of every call, so the tests can
# assert what travelled where (in particular that the pairing code is on stdin
# only). Bash 3.2 compatible.
# shellcheck disable=SC2016  # remote PowerShell variables are matched literally
set -u

HERE="$(cd "$(dirname "$0")" && pwd)"
SCRIPT="$HERE/win-session.sh"
TMP="$(mktemp -d "${TMPDIR:-/tmp}/win-session-test.XXXXXX")"
trap 'rm -rf "$TMP"' EXIT
mkdir -p "$TMP/bin"
PASS=0
FAIL=0

# Fake ssh. Remote commands carry a "scn:<kind>" marker comment, which the
# fake uses to tell the calls apart. It also keeps a tiny model of the box's
# lock ($REC/box/lock = "token expiry") using the $tok/$ttl the script sends, so
# the lock protocol (not the PowerShell itself) is tested. Knobs (env):
# FAKE_SSH_FAIL, FAKE_BEGIN_RC, FAKE_PENDING_POLLS, FAKE_DONE_LINE ("never" =
# stays pending), FAKE_POLL_FAIL, FAKE_NOW, FAKE_TASK_RUNNING, FAKE_NO_SESSION_DIR,
# FAKE_STEAL_LOCK, FAKE_UNKILLABLE (the job tree survives every kill), FAKE_LINGER
# (the job tree is still alive when done is read), FAKE_LOG_BOM.
cat > "$TMP/bin/ssh" <<'FAKE'
#!/bin/bash
n=$(cat "$REC/n" 2>/dev/null || echo 0)
n=$((n + 1))
echo "$n" > "$REC/n"
for a in "$@"; do printf '%s\n' "$a"; last=$a; done > "$REC/$n.args"
cat > "$REC/$n.stdin"
kind=$(printf '%s' "$last" | sed -n 's/.*scn:\([a-z]*\).*/\1/p')
echo "$kind" > "$REC/$n.kind"
[ "${FAKE_SSH_FAIL:-0}" = 1 ] && { echo "ssh: connect to host: Connection refused" >&2; exit 255; }
BOX="$REC/box"; mkdir -p "$BOX"
now=${FAKE_NOW:-$(date +%s)}
tok=$(printf '%s' "$last" | sed -n 's/.*\$tok="\([0-9a-f]*\)".*/\1/p')
flag() { printf '%s' "$last" | sed -n "s/.*\\\$$1=\([0-9]*\);.*/\1/p"; }
# $BOX/job is a live run.ps1 process tree of the test user; it outlives the task
# state (Stop-ScheduledTask alone does not end it, as seen on the real box).
start_task() {
  [ "${FAKE_STEAL_LOCK:-0}" = 1 ] && echo "thief 9999999999" > "$BOX/lock"
  echo started > "$BOX/started"; echo live > "$BOX/job"
}
case "$kind" in
  begin)
    [ -n "${FAKE_BEGIN_RC:-}" ] && exit "$FAKE_BEGIN_RC"
    [ "${FAKE_NO_SESSION_DIR:-0}" = 1 ] && { echo "C:\\scenery-session is missing" >&2; exit 77; }
    ttl=$(flag ttl)
    if [ -f "$BOX/lock" ]; then
      read -r _ exp < "$BOX/lock"
      if [ "$exp" -gt "$now" ]; then exit 75; fi
      echo takeover > "$BOX/takeover"
    fi
    if [ -f "$BOX/job" ] || [ "${FAKE_TASK_RUNNING:-0}" = 1 ]; then
      if [ "${FAKE_UNKILLABLE:-0}" = 1 ]; then echo "win-session: a leftover job could not be ended" >&2; exit 79; fi
      rm -f "$BOX/job"; echo ended > "$BOX/leftover-ended"
      echo "win-session: ended a leftover job on the box (process ids 1 2)" >&2
    fi
    echo "$tok $((now + ttl))" > "$BOX/lock"
    [ "$(flag start)" = 1 ] && start_task
    exit 0 ;;
  start) start_task; exit 0 ;;
  secret)
    [ -f "$BOX/lock" ] && read -r owner _ < "$BOX/lock" && [ "$owner" = "$tok" ] && cp "$REC/$n.stdin" "$BOX/code"
    sleep "${FAKE_SECRET_SLEEP:-0}"
    exit 0 ;;
  cleanup)
    sleep "${FAKE_CLEANUP_SLEEP:-0}"
    [ -f "$BOX/lock" ] || exit 82
    read -r owner _ < "$BOX/lock"
    if [ "$owner" != "$tok" ]; then echo left > "$BOX/cleanup-result"; exit 82; fi
    rc=0
    rm -f "$BOX/code"
    if [ "$(flag stop)" = 1 ] && [ -f "$BOX/job" ]; then
      echo "win-session: still running: fake child" >&2
      if [ "${FAKE_UNKILLABLE:-0}" = 1 ]; then rc=79; else rm -f "$BOX/job"; echo killed > "$BOX/killed"; fi
    fi
    if [ "$(flag log)" = 1 ]; then
      [ "${FAKE_LOG_BOM:-0}" = 1 ] && printf '\357\273\277'; printf 'fake job log line\r\n'
    fi
    if [ "$rc" = 0 ]; then rm -f "$BOX/lock"; echo removed > "$BOX/cleanup-result"; else echo kept > "$BOX/cleanup-result"; fi
    exit "$rc" ;;
  poll)
    sleep "${FAKE_POLL_SLEEP:-0}"
    [ "${FAKE_POLL_FAIL:-0}" = 1 ] && { echo "ssh: connection reset" >&2; exit 255; }
    p=$(cat "$REC/polls" 2>/dev/null || echo 0); p=$((p + 1)); echo "$p" > "$REC/polls"
    if [ "${FAKE_DONE_LINE:-DONE:0}" != never ] && [ "$p" -gt "${FAKE_PENDING_POLLS:-1}" ]; then
      [ "${FAKE_DONE_LINE:-DONE:0}" != UNSAFE ] && [ "${FAKE_LINGER:-0}" != 1 ] && rm -f "$BOX/job"
      printf '%s\r\n' "${FAKE_DONE_LINE:-DONE:0}"
    else
      printf 'PENDING\r\n'
    fi ;;
esac
exit 0
FAKE
chmod +x "$TMP/bin/ssh"
printf '#!/bin/bash\nexit 1\n' > "$TMP/bin/aws"
chmod +x "$TMP/bin/aws"

ok()   { PASS=$((PASS + 1)); echo "ok   - $1"; }
bad()  { FAIL=$((FAIL + 1)); echo "FAIL - $1"; }
check() { # check <name> <expected> <actual>
  if [ "$2" = "$3" ]; then ok "$1"; else bad "$1 (expected '$2', got '$3')"; fi
}

new_case() {
  REC="$TMP/rec.$1"
  rm -rf "$REC"; mkdir -p "$REC"
  export REC
  unset FAKE_POLL_SLEEP FAKE_CLEANUP_SLEEP FAKE_SECRET_SLEEP FAKE_UNKILLABLE FAKE_LINGER FAKE_LOG_BOM FAKE_SSH_FAIL FAKE_BEGIN_RC FAKE_PENDING_POLLS FAKE_DONE_LINE FAKE_POLL_FAIL FAKE_NOW FAKE_TASK_RUNNING FAKE_NO_SESSION_DIR FAKE_STEAL_LOCK
}

# run_script <stdin-file> <args...>: runs with the fake PATH; sets RC, OUT, ERR.
run_script() {
  local in=$1; shift
  PATH="$TMP/bin:$PATH" SCENERY_WIN_HOST=203.0.113.9 SCENERY_WIN_KEY="$TMP/key" \
    SCENERY_WIN_POLL="${POLL:-0}" bash "$SCRIPT" "$@" < "$in" > "$TMP/out" 2> "$TMP/err"
  RC=$?
  OUT=$(cat "$TMP/out"); ERR=$(cat "$TMP/err")
}

# kind_files <kind> <ext>: recorded files for calls of this kind, in order.
kind_files() {
  local i n
  n=$(cat "$REC/n" 2>/dev/null || echo 0)
  i=1
  while [ "$i" -le "$n" ]; do
    if [ "$(cat "$REC/$i.kind")" = "$1" ]; then echo "$REC/$i.$2"; fi
    i=$((i + 1))
  done
}
count_kind() { kind_files "$1" kind | wc -l | tr -d ' '; }
first_no() { local f; f=$(kind_files "$1" kind | awk 'NR==1'); f=${f%.kind}; echo "${f##*/}"; }

# 0. The script must exist (this is the case that fails first).
if [ ! -f "$SCRIPT" ]; then
  echo "FAIL - scripts/win-session.sh is missing"
  exit 1
fi

# 1. run: job text reaches the box intact on stdin, exit 0 passes through.
new_case 1
CMD=$'Write-Output \'it\'\'s "quoted" $env:USERNAME; $x = @(1,2)\nGet-Date; \'a;b\' `n'
printf '' > "$TMP/empty"
run_script "$TMP/empty" run -- "$CMD"
check "run: exit code 0" 0 "$RC"
printf '%s' "$CMD" > "$TMP/expected"
begin_stdin="$REC/$(first_no begin).stdin"
job_tail=$(tail -c "$(wc -c < "$TMP/expected" | tr -d ' ')" "$begin_stdin")
if [ "$job_tail" = "$CMD" ] && [ "$(wc -c < "$begin_stdin")" -gt "$(wc -c < "$TMP/expected")" ]; then ok "run: job text arrives byte for byte on stdin, after the no-input preamble"; else bad "run: job text differs on stdin"; fi
case "$(cat "$begin_stdin")" in *'CreateFileW("NUL"'*'SetStdHandle(-10'*'[Console]::SetIn([IO.TextReader]::Null)'*) ok "run: every job starts with an empty stdin (NUL as standard input)";; *) bad "run: no empty-stdin preamble";; esac
case "$(cat "$begin_stdin")" in *'function global:Read-Host { throw'*) ok "run: Read-Host fails at once instead of waiting";; *) bad "run: Read-Host can still wait";; esac
if grep -qF -e 'quoted' "$REC"/*.args; then bad "run: job text leaked into an argument list"; else ok "run: job text is in no argument"; fi
case "$OUT" in *"fake job log line"*) ok "run: job log is printed";; *) bad "run: job log missing from stdout";; esac
seq=""; i=1; n=$(cat "$REC/n")
while [ "$i" -le "$n" ]; do seq="$seq $(cat "$REC/$i.kind")"; i=$((i + 1)); done
check "run: call order begin (starts the task), poll, poll, cleanup (prints the log)" " begin poll poll cleanup" "$seq"
check "run: cleanup ran once" 1 "$(count_kind cleanup)"
check "run: normal cleanup does not stop the task" 1 "$(kind_files cleanup args | xargs grep -l -F -e '$stop=0' | wc -l | tr -d ' ')"
tok1=$(sed -n 's/.*\$tok="\([0-9a-f]*\)".*/\1/p' "$REC/$(first_no begin).args" | head -1)
tok2=$(sed -n 's/.*\$tok="\([0-9a-f]*\)".*/\1/p' "$REC/$(first_no cleanup).args" | head -1)
if [ -n "$tok1" ] && [ "$tok1" = "$tok2" ] && [ "${#tok1}" -ge 16 ]; then ok "run: begin and cleanup carry the same random token"; else bad "run: token missing or different ('$tok1' vs '$tok2')"; fi
check "run: own lock removed at the end" "removed" "$(cat "$REC/box/cleanup-result" 2>/dev/null)"
if grep -q 'secret' "$REC/$(first_no begin).args"; then ok "run: begin removes a leftover secret\\code"; else bad "run: begin leaves a leftover secret\\code"; fi
if grep -q 'Administrator@203.0.113.9' "$REC/1.args" && grep -qx 'BatchMode=yes' "$REC/1.args"; then ok "run: ssh options and Administrator@host as in win-check"; else bad "run: ssh args differ from win-check"; fi
begin_no=$(first_no begin)
case "$(cat "$REC/$begin_no.args")" in *'$start=1;'*'job.ps1" -Value $job'*'Start-ScheduledTask'*) ok "run: begin writes the job, then starts the task";; *) bad "run: begin does not write the job before starting the task";; esac
check "run: no separate start call" 0 "$(count_kind start)"
if grep -q "out" "$REC/$begin_no.args" && grep -q 'job.ps1' "$REC/$begin_no.args"; then ok "run: begin clears out\\ and writes job.ps1"; else bad "run: begin step lacks out\\ clear or job.ps1"; fi

# 2. job exit code passes through.
new_case 2
FAKE_DONE_LINE="DONE:7" run_script "$TMP/empty" run -- 'exit 7'
check "run: job exit code 7 passed through" 7 "$RC"

# 3. timeout gives 124 and stops the task.
new_case 3
POLL=1 FAKE_DONE_LINE=never run_script "$TMP/empty" run --timeout 2 -- 'Start-Sleep 99'
check "run: timeout exits 124" 124 "$RC"
check "run: timeout cleanup asks to stop the task" 1 "$(kind_files cleanup args | xargs grep -l -F -e '$stop=1' | wc -l | tr -d ' ')"
check "run: lock released after timeout" 1 "$(count_kind cleanup)"

# 4. missing or non-numeric done is an error, not success.
new_case 4
FAKE_DONE_LINE="DONE:" run_script "$TMP/empty" run -- 'x'
check "run: empty done file is an error (125)" 125 "$RC"
new_case 5
FAKE_DONE_LINE="DONE:abc" run_script "$TMP/empty" run -- 'x'
check "run: non-numeric done is an error (125)" 125 "$RC"
case "$ERR" in *done*) ok "run: error message names done";; *) bad "run: no clear message ($ERR)";; esac
new_case 6
FAKE_DONE_LINE="DONE:99999999999999" run_script "$TMP/empty" run -- 'x'
if [ "$RC" -ne 0 ]; then ok "run: huge exit code never reads as success"; else bad "run: huge exit code gave 0"; fi

# 5. ssh failure and missing host.
new_case 7
FAKE_SSH_FAIL=1 run_script "$TMP/empty" run -- 'x'
check "ssh failure exits 125" 125 "$RC"
case "$ERR" in *ssh*) ok "ssh failure message is clear";; *) bad "ssh failure message unclear ($ERR)";; esac
new_case 8
PATH="$TMP/bin:$PATH" SCENERY_WIN_HOST='' bash "$SCRIPT" run -- 'x' < "$TMP/empty" > "$TMP/out" 2> "$TMP/err"; RC=$?
check "host not found exits 125" 125 "$RC"
case "$(cat "$TMP/err")" in *scenery-wintest*) ok "host-not-found message is clear";; *) bad "host-not-found message unclear";; esac
check "host not found: ssh never called" 0 "$(cat "$REC/n" 2>/dev/null || echo 0)"

# 6. a job already running is refused and its lock is left alone.
new_case 9
FAKE_BEGIN_RC=75 run_script "$TMP/empty" run -- 'x'
check "busy: exit 126" 126 "$RC"
case "$ERR" in *"already running"*) ok "busy: message says a job is running";; *) bad "busy: no clear message ($ERR)";; esac
check "busy: other run's lock not removed" 0 "$(count_kind cleanup)"
check "busy: task not started" "" "$(cat "$REC/box/started" 2>/dev/null)"

# 7. argument errors.
new_case 10
run_script "$TMP/empty" run --timeout abc -- 'x'
check "bad --timeout exits 2" 2 "$RC"
run_script "$TMP/empty" run
check "run without a command exits 2" 2 "$RC"

# 8. pair: the code only ever travels on stdin of the secret write.
CODE='S3cr3t-Pair-Code-9Q7XZ'
new_case 11
printf '%s\n' "$CODE" > "$TMP/code_in"
run_script "$TMP/code_in" pair
check "pair: exit 0" 0 "$RC"
sec_no=$(first_no secret); sec_stdin="$REC/$sec_no.stdin"
if [ -n "$sec_no" ] && [ "$(tr -d '\r\n' < "$sec_stdin")" = "$CODE" ]; then ok "pair: code is on stdin of the secret write"; else bad "pair: code not on secret write stdin"; fi
leaks=""
for f in "$REC"/* "$TMP/out" "$TMP/err"; do
  [ "$f" = "$sec_stdin" ] && continue
  if grep -qF -e "$CODE" "$f" 2>/dev/null; then leaks="$leaks $f"; fi
done
if [ -z "$leaks" ]; then ok "pair: code in no argument, no other stdin, not in script stdout/stderr"; else bad "pair: code leaked into:$leaks"; fi
if grep -qF -e "$CODE" "$sec_stdin" && ! grep -qF -e "$CODE" "$REC/$sec_no.args"; then ok "pair: secret write arguments are code-free"; else bad "pair: secret write arguments hold the code"; fi
jobtxt=$(cat "$REC/$(first_no begin).stdin")
case "$jobtxt" in *'SCN_PAIR_CODE'*'secret\code'*) ok "pair: job reads secret\\code into SCN_PAIR_CODE";; *'secret\code'*'SCN_PAIR_CODE'*) ok "pair: job reads secret\\code into SCN_PAIR_CODE";; *) bad "pair: job lacks SCN_PAIR_CODE/secret\\code";; esac
case "$jobtxt" in *'Remove-Item'*) ok "pair: job deletes the code file";; *) bad "pair: job does not delete the code file";; esac
case "$jobtxt" in *'$exe = "C:\Users\scntest\scenery-test\scenery.exe"'*'$null | & $exe auth pair --registry-url https://dev.scenery.dev'*) ok "pair: job runs the runner by its full path, no input, against dev";; *) bad "pair: job lacks the full-path auth pair command";; esac
case "$jobtxt" in *'Test-Path -LiteralPath $exe'*'Remove-Item Env:SCN_PAIR_CODE -ErrorAction SilentlyContinue; [Console]::Error.WriteLine("win-session: no runner'*) ok "pair: job says so when the runner is missing";; *) bad "pair: no check for the runner path";; esac
case "$jobtxt" in *'try { $ErrorActionPreference = "Continue"; $null | & $exe auth pair --registry-url https://dev.scenery.dev 2>&1 | ForEach-Object { "$_" }; $rc = '*) ok "pair: runner stderr merged as text under Continue, exit code taken right after";; *) bad "pair: runner call can be failed by its stderr";; esac
case "$jobtxt" in *'$rc = if ($null -eq $LASTEXITCODE) { 1 } else { $LASTEXITCODE } }'*) ok "pair: a runner that never ran (no LASTEXITCODE) exits 1, not 0";; *) bad "pair: a null LASTEXITCODE exits 0";; esac
case "$jobtxt" in *'finally { $ErrorActionPreference = "Stop"; Remove-Item Env:SCN_PAIR_CODE -ErrorAction SilentlyContinue }'*'exit $rc'*) ok "pair: finally removes SCN_PAIR_CODE, then exits with the runner code";; *) bad "pair: no finally around the runner call";; esac
pre=${jobtxt%%\$ErrorActionPreference = \"Stop\"*}
case "$pre" in *ErrorActionPreference*) bad "preamble sets ErrorActionPreference";; *'SetStdHandle'*) ok "preamble leaves ErrorActionPreference alone";; *) bad "preamble missing before the pair job";; esac
if [ "$(first_no begin)" -lt "$sec_no" ] && [ "$sec_no" -lt "$(first_no start)" ]; then ok "pair: order is job, secret, start"; else bad "pair: wrong call order"; fi
case "$OUT$ERR" in *"$CODE"*) bad "pair: code echoed";; *) ok "pair: code not echoed";; esac

# 9. pair: when the job fails or times out the code file is still removed.
new_case 12
printf '%s\n' "$CODE" > "$TMP/code_in"
FAKE_DONE_LINE="DONE:3" run_script "$TMP/code_in" pair
check "pair: failing job exit code passed through" 3 "$RC"
cl="$REC/$(first_no cleanup).args"
if [ -f "$cl" ] && grep -q 'secret' "$cl" && [ "$(first_no cleanup)" -gt "$(first_no secret)" ]; then ok "pair: failing job still removes the code file"; else bad "pair: no code-file cleanup after failure"; fi
new_case 13
printf '%s\n' "$CODE" > "$TMP/code_in"
POLL=1 FAKE_DONE_LINE=never run_script "$TMP/code_in" pair --timeout 2
check "pair: timeout exits 124" 124 "$RC"
cl="$REC/$(first_no cleanup).args"
if [ -f "$cl" ] && grep -q 'secret' "$cl"; then ok "pair: timeout still removes the code file"; else bad "pair: no code-file cleanup after timeout"; fi
if grep -rqF -e "$CODE" "$TMP/out" "$TMP/err"; then bad "pair: code in output after timeout"; else ok "pair: code not in output after timeout"; fi
new_case 14
printf '\n' > "$TMP/code_in"
run_script "$TMP/code_in" pair
check "pair: empty code exits 2 and sends nothing" "2 0" "$RC $(cat "$REC/n" 2>/dev/null || echo 0 | tr -d ' ')"

# 10. Lock ownership.
NOW=1800000000
# 10a. a short-timeout run against a live long-timeout lock is refused, lock untouched.
new_case 15; mkdir -p "$REC/box"
echo "holder600 $((NOW + 700))" > "$REC/box/lock"
FAKE_NOW=$NOW run_script "$TMP/empty" run --timeout 10 -- 'x'
check "lock: short run refused against a live long lock (126)" 126 "$RC"
check "lock: holder's lock untouched" "holder600 $((NOW + 700))" "$(cat "$REC/box/lock")"
check "lock: refused run did not start or clean up" " 0" "$(cat "$REC/box/started" 2>/dev/null) $(count_kind cleanup)"
# 10b. a lock past its own deadline with the task idle is taken over.
new_case 16; mkdir -p "$REC/box"
echo "old $((NOW - 5))" > "$REC/box/lock"
FAKE_NOW=$NOW run_script "$TMP/empty" run --timeout 10 -- 'x'
check "lock: expired lock with idle task is taken over (rc 0)" 0 "$RC"
check "lock: takeover happened and the new run started" "takeover started" "$(cat "$REC/box/takeover" 2>/dev/null) $(cat "$REC/box/started" 2>/dev/null)"
# 10c. an expired lock with the task still Running: the leftover is ended, the run goes on.
new_case 17; mkdir -p "$REC/box"
echo "old $((NOW - 5))" > "$REC/box/lock"
FAKE_NOW=$NOW FAKE_TASK_RUNNING=1 run_script "$TMP/empty" run -- 'x'
check "lock: expired lock with task Running: leftover ended, run done (rc 0)" "0 ended" "$RC $(cat "$REC/box/leftover-ended" 2>/dev/null)"
# 10d. the deadline sent is the run's own timeout plus 120 s.
new_case 18
FAKE_NOW=$NOW run_script "$TMP/empty" run --timeout 50 -- 'x'
if grep -q -F -e '$ttl=170;' "$REC/$(first_no begin).args"; then ok "lock: deadline is timeout + 120 s"; else bad "lock: wrong ttl sent"; fi
# 10e. cleanup with a token that is not ours leaves the lock.
new_case 19
FAKE_STEAL_LOCK=1 run_script "$TMP/empty" run -- 'x'
check "lock: cleanup with a non-matching token leaves the lock" "left" "$(cat "$REC/box/cleanup-result")"
check "lock: other owner's lock still there" "thief 9999999999" "$(cat "$REC/box/lock")"
# 10f. ssh failure at begin: cleanup is token-guarded, another run's lock survives.
new_case 20; mkdir -p "$REC/box"
echo "holder $((NOW + 700))" > "$REC/box/lock"
FAKE_NOW=$NOW FAKE_SSH_FAIL=1 run_script "$TMP/empty" run -- 'x'
check "lock: ssh failure at begin exits 125" 125 "$RC"
check "lock: other run's lock survives a failed begin" "holder $((NOW + 700))" "$(cat "$REC/box/lock")"
# 10g. lock cannot be created for another reason: its own error, not "already running".
new_case 21
FAKE_NO_SESSION_DIR=1 run_script "$TMP/empty" run -- 'x'
check "lock: missing session folder exits 125" 125 "$RC"
case "$ERR" in *"already running"*) bad "lock: create failure called 'already running'";; *scenery-session*) ok "lock: create failure reported as its own error";; *) bad "lock: create failure message unclear ($ERR)";; esac
check "lock: create failure runs no cleanup" 0 "$(count_kind cleanup)"

# 10h. Windows PowerShell 5.1 has no New-Item -LiteralPath (live failure, round 3).
new_case 28
run_script "$TMP/empty" run -- 'x'
if grep -h -E 'New-Item[^;]*-LiteralPath' "$REC"/*.args | grep -q .; then bad "New-Item uses -LiteralPath (not in 5.1)"; else ok "New-Item uses -Path (5.1 has no -LiteralPath on New-Item)"; fi
if grep -h -E -e '-AsByteStream|\?\?|\?\.|utf8NoBOM|Join-String|&& |\|\| ' "$REC"/*.args | grep -q .; then bad "PowerShell 7 only syntax in box text"; else ok "no PowerShell 7 only syntax in box text"; fi

# 11. a failing poll is an ssh failure (125), not a timeout.
new_case 22
FAKE_POLL_FAIL=1 run_script "$TMP/empty" run --timeout 30 -- 'x'
check "poll: ssh failing on every poll exits 125" 125 "$RC"
case "$ERR" in *"timed out"*) bad "poll: reported as a timeout";; *) ok "poll: not reported as a timeout";; esac
check "poll: three failed polls then stop" 3 "$(count_kind poll)"
check "poll: cleanup stops the task" 1 "$(kind_files cleanup args | xargs grep -l -F -e '$stop=1' | wc -l | tr -d ' ')"

# 12. negative Windows exit code.
new_case 23
FAKE_DONE_LINE="DONE:-1073741819" run_script "$TMP/empty" run -- 'x'
check "run: negative exit code exits 1" 1 "$RC"
case "$ERR" in *"-1073741819"*) ok "run: negative code named in the message";; *) bad "run: negative code not in message ($ERR)";; esac

# 13. the box side never deletes or reads through a link in the shared out\ folder.
new_case 24
run_script "$TMP/empty" run -- 'x'
bt=$(cat "$REC/$(first_no begin).args")
if printf '%s' "$bt" | grep -q -F -e 'Recurse'; then bad "begin holds a recursive delete"; else ok "begin: no recursive delete anywhere"; fi
if printf '%s' "$bt" | grep -q -F -e '$out = "$s\out"' && ! printf '%s' "$bt" | grep -q -e 'Remove-Item[^;]*\$out[^\\]*;' ; then ok "begin: out\\ itself is never deleted"; else bad "begin: out\\ may be deleted"; fi
case "$bt" in *'@("done", "job.log")'*'Remove-Item -Force -LiteralPath $f'*) ok "begin: deletes done and job.log by literal name";; *) bad "begin: no by-name delete of done/job.log";; esac
case "$bt" in *'ReparsePoint'*'out is missing, a link or not a folder'*) ok "begin: reparse-point check on out and on each file";; *) bad "begin: reparse-point check missing";; esac
if printf '%s' "$bt" | grep -q -E 'New-Item[^;]*\$out'; then bad "begin: recreates out\\"; else ok "begin: does not recreate out\\"; fi
for k in poll begin cleanup; do
  t=$(cat "$REC/$(first_no $k).args")
  case "$t" in *Recurse*) bad "$k: recursive delete";; *) ok "$k: no recursive delete";; esac
done
case "$(cat "$REC/$(first_no poll).args")$(cat "$REC/$(first_no cleanup).args")" in *'Test-Link'*'Test-Link'*'job.log'*) ok "poll and log: reparse-point check before reading";; *) bad "poll/log: no reparse-point check";; esac
if cat "$REC"/*.args | grep -E 'Get-Content|Set-Content|Remove-Item' | grep -v -e 'LiteralPath' | grep -q .; then bad "a path cmdlet lacks -LiteralPath"; else ok "all box-side path cmdlets use -LiteralPath"; fi
# UNSAFE poll answer stops the run with 125, not a timeout
new_case 25
FAKE_DONE_LINE=UNSAFE run_script "$TMP/empty" run -- 'x'
check "poll: link in out\\ exits 125" 125 "$RC"
check "poll: link case stops the task" 1 "$(kind_files cleanup args | xargs grep -l -F -e '$stop=1' | wc -l | tr -d ' ')"
# timeout stops the task and the log has no BOM
new_case 26
POLL=1 FAKE_DONE_LINE=never run_script "$TMP/empty" run --timeout 2 -- 'x'
check "timeout (124) cleanup asks to stop the task" 1 "$(kind_files cleanup args | xargs grep -l -F -e '$stop=1' | wc -l | tr -d ' ')"
new_case 27
FAKE_LOG_BOM=1 run_script "$TMP/empty" run -- 'x'
if [ "$(head -c 3 "$TMP/out" | od -An -tx1 | tr -d ' \n')" = "efbbbf" ]; then bad "log: BOM not stripped"; else ok "log: leading UTF-8 BOM stripped"; fi

# 14. A job that does not finish is ended with its whole process tree before the
# lock goes (Stop-ScheduledTask alone leaves it running: live finding, round 3).
new_case 30
POLL=1 FAKE_DONE_LINE=never run_script "$TMP/empty" run --timeout 2 -- 'ping -n 60 127.0.0.1'
check "kill: timeout exits 124" 124 "$RC"
check "kill: timed-out job tree ended" "killed" "$(cat "$REC/box/killed" 2>/dev/null)"
check "kill: no job process left after a timeout" "" "$(cat "$REC/box/job" 2>/dev/null)"
check "kill: lock released only after the tree is gone" "removed" "$(cat "$REC/box/cleanup-result" 2>/dev/null)"
case "$OUT" in *"fake job log line"*) ok "kill: timeout still prints the log";; *) bad "kill: timeout log missing";; esac
check "kill: timeout costs one cleanup call, no separate log call" "1 0" "$(count_kind cleanup) $(count_kind log)"
# 14b. a job tree that survives the kill keeps the lock and is a bad state (125).
new_case 31
POLL=1 FAKE_DONE_LINE=never FAKE_UNKILLABLE=1 run_script "$TMP/empty" run --timeout 2 -- 'x'
check "kill: job that cannot be ended exits 125" 125 "$RC"
check "kill: lock kept while the job lives" "kept" "$(cat "$REC/box/cleanup-result" 2>/dev/null)"
case "$ERR" in *"could not be ended"*) ok "kill: message says the job could not be ended";; *) bad "kill: no clear message ($ERR)";; esac
# 14c. a poll failure (job state unknown) also ends the tree.
new_case 32
FAKE_POLL_FAIL=1 run_script "$TMP/empty" run --timeout 30 -- 'x'
check "kill: poll failure ends the job tree" "killed" "$(cat "$REC/box/killed" 2>/dev/null)"
# 14d. a job that finished normally is never killed, even if its tree is still exiting.
new_case 33
FAKE_LINGER=1 run_script "$TMP/empty" run -- 'x'
check "kill: finished job exits 0" 0 "$RC"
check "kill: finished job's processes are not killed" "live" "$(cat "$REC/box/job" 2>/dev/null)"
check "kill: finished job's cleanup does not stop" 1 "$(kind_files cleanup args | xargs grep -l -F -e '$stop=0;' | wc -l | tr -d ' ')"
# 14e. how the box finds the job: run.ps1 (or job.ps1) of the task's own user, plus descendants.
new_case 34
POLL=1 FAKE_DONE_LINE=never run_script "$TMP/empty" run --timeout 2 -- 'x'
ct=$(cat "$REC/$(first_no cleanup).args")
case "$ct" in *'Win32_Process'*'GetOwner'*'ParentProcessId'*) ok "kill: finds processes by owner and parent";; *) bad "kill: no owner/parent lookup";; esac
case "$ct" in *'Principal.UserId'*) ok "kill: owner is the task's own user";; *) bad "kill: owner not taken from the task";; esac
case "$ct" in *'C:\\scenery-session\\(run|job)\.ps1'*) ok "kill: matches the session's run.ps1 by command line";; *) bad "kill: no run.ps1 command line match";; esac
case "$ct" in *'Stop-JobTree'*'Stop-ScheduledTask'*'Get-JobTree'*'Remove-Item'*'$o'*) ok "kill: tree ended, task stopped, then checked, before the lock goes";; *) bad "kill: wrong order of kill, stop, check and lock removal";; esac
if grep -h -i -E -e 'Stop-Process[^;]*-Name|taskkill[^;]*/IM|Get-Process[^;]*-Name|Get-Process +powershell' "$REC"/*.args | grep -q .; then bad "kill: a loose match by process name"; else ok "kill: never ends processes by name"; fi
# 15. Begin and a leftover job (started behind the script's back).
# 15a. task Ready, no lock, a run.ps1 tree alive: ended, one stderr line, run goes on.
new_case 35; mkdir -p "$REC/box"; echo live > "$REC/box/job"
run_script "$TMP/empty" run -- 'x'
check "leftover: no lock, task Ready: ended and the run goes on (rc 0)" "0 ended" "$RC $(cat "$REC/box/leftover-ended" 2>/dev/null)"
case "$ERR" in *"ended a leftover job"*) ok "leftover: reported on stderr";; *) bad "leftover: not reported ($ERR)";; esac
case "$(cat "$REC/$(first_no begin).args")" in *'Get-JobTree'*'Stop-JobTree'*) ok "leftover: begin looks for job processes whatever the task state";; *) bad "leftover: begin does not look for job processes";; esac
# 15b. a leftover under a live lock: refused 126, nothing touched.
new_case 36; mkdir -p "$REC/box"; echo live > "$REC/box/job"
echo "holder $((NOW + 700))" > "$REC/box/lock"
FAKE_NOW=$NOW run_script "$TMP/empty" run -- 'x'
check "leftover: live lock refuses (126)" 126 "$RC"
check "leftover: live lock's job untouched" "live" "$(cat "$REC/box/job" 2>/dev/null)"
# 15c. a leftover that cannot be ended: 125, task not started.
new_case 37; mkdir -p "$REC/box"; echo live > "$REC/box/job"
FAKE_UNKILLABLE=1 run_script "$TMP/empty" run -- 'x'
check "leftover: cannot be ended exits 125" 125 "$RC"
check "leftover: task not started" "" "$(cat "$REC/box/started" 2>/dev/null)"
case "$ERR" in *"leftover job"*) ok "leftover: message names the leftover job";; *) bad "leftover: unclear message ($ERR)";; esac
# 15d. pair starts the task only after the secret write.
new_case 38
printf '%s\n' "$CODE" > "$TMP/code_in"
run_script "$TMP/code_in" pair
if grep -q -F -e '$start=0;' "$REC/$(first_no begin).args"; then ok "pair: begin does not start the task"; else bad "pair: begin starts the task before the code is written"; fi

# 16. Round 5 (live): pair looked hung (no output for 35 s) and an interrupt left the lock.
# 16a. pair waits 120 s by default; --timeout still overrides.
new_case 40
printf '%s\n' "$CODE" > "$TMP/code_in"
run_script "$TMP/code_in" pair
if grep -q -F -e '$ttl=240;' "$REC/$(first_no begin).args"; then ok "pair: default timeout 120 s"; else bad "pair: default timeout is not 120 s"; fi
new_case 41
printf '%s\n' "$CODE" > "$TMP/code_in"
run_script "$TMP/code_in" pair --timeout 30
if grep -q -F -e '$ttl=150;' "$REC/$(first_no begin).args"; then ok "pair: --timeout overrides the default"; else bad "pair: --timeout ignored"; fi
new_case 42
run_script "$TMP/empty" run -- 'x'
if grep -q -F -e '$ttl=720;' "$REC/$(first_no begin).args"; then ok "run: default timeout stays 600 s"; else bad "run: default timeout changed"; fi
# 16b. progress on stderr while waiting, and a line for each phase.
new_case 43
POLL=1 SCENERY_WIN_PROGRESS=1 FAKE_PENDING_POLLS=3 run_script "$TMP/empty" run --timeout 30 -- 'x'
case "$ERR" in *"waiting for the job: "*"s of 30s"*) ok "progress: elapsed seconds on stderr while waiting";; *) bad "progress: no waiting line ($ERR)";; esac
case "$ERR" in *"preparing the job"*"job started"*) ok "progress: says when it prepares and starts the job";; *) bad "progress: no phase lines ($ERR)";; esac
case "$OUT" in *"waiting for the job"*) bad "progress: written to stdout";; *) ok "progress: not on stdout";; esac
new_case 44
printf '%s\n' "$CODE" > "$TMP/code_in"
POLL=1 SCENERY_WIN_PROGRESS=1 FAKE_PENDING_POLLS=3 run_script "$TMP/code_in" pair
case "$ERR" in *"sending the pairing code"*"waiting for the job"*) ok "progress: pair says it sends the code, then waits";; *) bad "progress: pair phase lines missing ($ERR)";; esac
case "$OUT$ERR" in *"$CODE"*) bad "progress: code in a progress line";; *) ok "progress: no code in any line";; esac
# 16c. a timeout says what was still running.
new_case 45
POLL=1 FAKE_DONE_LINE=never run_script "$TMP/empty" run --timeout 2 -- 'x'
case "$ERR" in *"still running: fake child"*"timed out after 2s"*) ok "timeout: names what was still running";; *) bad "timeout: does not say what was running ($ERR)";; esac
case "$(cat "$REC/$(first_no cleanup).args")" in *'CommandLine'*'still running: '*'Stop-JobTree'*) ok "timeout: box lists the tree's command lines before ending it";; *) bad "timeout: box does not list what runs";; esac
new_case 46
printf '%s\n' "$CODE" > "$TMP/code_in"
POLL=1 FAKE_DONE_LINE=never run_script "$TMP/code_in" pair --timeout 2
case "$ERR" in *"timed out after 2s while running scenery.exe auth pair"*) ok "timeout: pair names auth pair";; *) bad "timeout: pair message unclear ($ERR)";; esac
check "timeout: pair code file gone" "" "$(cat "$REC/box/code" 2>/dev/null)"
# 16d. the runner path comes from SCENERY_WIN_RUNNER, checked.
new_case 47
printf '%s\n' "$CODE" > "$TMP/code_in"
SCENERY_WIN_RUNNER='D:\tools\scenery.exe' run_script "$TMP/code_in" pair
case "$(cat "$REC/$(first_no begin).stdin")" in *'$exe = "D:\tools\scenery.exe"'*) ok "pair: SCENERY_WIN_RUNNER sets the runner path";; *) bad "pair: SCENERY_WIN_RUNNER ignored";; esac
new_case 48
printf '%s\n' "$CODE" > "$TMP/code_in"
SCENERY_WIN_RUNNER='C:\x"; whoami; ".exe' run_script "$TMP/code_in" pair
check "pair: unsafe SCENERY_WIN_RUNNER refused before ssh" "2 0" "$RC $(cat "$REC/n" 2>/dev/null || echo 0)"
new_case 53
printf '%s\n' "$CODE" > "$TMP/code_in"
LC_ALL=en_US.UTF-8 SCENERY_WIN_RUNNER=$'C:\\Us\xc3\xa9rs\\scenery.exe' run_script "$TMP/code_in" pair
check "pair: non-ASCII SCENERY_WIN_RUNNER refused in a UTF-8 locale" "2 0" "$RC $(cat "$REC/n" 2>/dev/null || echo 0)"
# 16e. the secret write only writes under our own lock.
new_case 49
printf '%s\n' "$CODE" > "$TMP/code_in"
FAKE_STEAL_LOCK=0 run_script "$TMP/code_in" pair
case "$(cat "$REC/$(first_no secret).args")" in *'$tok="'*'-eq $tok'*) ok "secret: written only while the lock holds our token";; *) bad "secret: no token check";; esac
# 16f. an interrupt (and a second one during cleanup) still ends the job and leaves nothing.
interrupt_case() { # interrupt_case <name> <second signal 0|1> <mode args...>
  local name=$1 twice=$2; shift 2
  set -m
  PATH="$TMP/bin:$PATH" SCENERY_WIN_HOST=203.0.113.9 SCENERY_WIN_KEY="$TMP/key" SCENERY_WIN_POLL=1 \
    bash "$SCRIPT" "$@" < "$TMP/code_in" > "$TMP/out" 2> "$TMP/err" &
  local pid=$!
  set +m
  local i=0
  while [ "$i" -lt 50 ] && [ "$(count_kind "$WAIT_KIND")" = 0 ]; do sleep 0.1; i=$((i + 1)); done
  sleep 0.3
  kill -INT -- "-$pid" 2>/dev/null
  if [ "$twice" = 1 ]; then
    i=0; while [ "$i" -lt 50 ] && [ "$(count_kind cleanup)" = 0 ]; do sleep 0.1; i=$((i + 1)); done
    sleep 0.3; kill -INT -- "-$pid" 2>/dev/null
  fi
  wait "$pid"; RC=$?
  ERR=$(cat "$TMP/err")
  check "interrupt ($name): exits 130" 130 "$RC"
  check "interrupt ($name): cleanup ended the job and released the lock" "removed " "$(cat "$REC/box/cleanup-result" 2>/dev/null) $(cat "$REC/box/job" 2>/dev/null)"
  check "interrupt ($name): no code file left" "" "$(cat "$REC/box/code" 2>/dev/null)"
}
printf '%s\n' "$CODE" > "$TMP/code_in"
new_case 50; export FAKE_DONE_LINE=never FAKE_POLL_SLEEP=2; WAIT_KIND=poll
interrupt_case "while waiting" 0 run --timeout 60 -- 'x'
case "$ERR" in *"cleaning up on the box"*) ok "interrupt: says it is cleaning up";; *) bad "interrupt: no cleanup line ($ERR)";; esac
new_case 51; export FAKE_DONE_LINE=never FAKE_POLL_SLEEP=2 FAKE_CLEANUP_SLEEP=2; WAIT_KIND=poll
interrupt_case "twice, second during cleanup" 1 run --timeout 60 -- 'x'
new_case 52; export FAKE_SECRET_SLEEP=2; WAIT_KIND=secret
interrupt_case "pair, during the code write" 0 pair
unset FAKE_DONE_LINE FAKE_POLL_SLEEP FAKE_CLEANUP_SLEEP FAKE_SECRET_SLEEP

echo "---"
echo "passed: $PASS  failed: $FAIL"
[ "$FAIL" -eq 0 ]
