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
# FAKE_STEAL_LOCK.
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
case "$kind" in
  begin)
    [ -n "${FAKE_BEGIN_RC:-}" ] && exit "$FAKE_BEGIN_RC"
    [ "${FAKE_NO_SESSION_DIR:-0}" = 1 ] && { echo "C:\\scenery-session is missing" >&2; exit 77; }
    ttl=$(printf '%s' "$last" | sed -n 's/.*\$ttl=\([0-9]*\);.*/\1/p')
    if [ -f "$BOX/lock" ]; then
      read -r _ exp < "$BOX/lock"
      if [ "${FAKE_TASK_RUNNING:-0}" = 1 ] || [ "$exp" -gt "$now" ]; then exit 75; fi
      echo takeover > "$BOX/takeover"
    elif [ "${FAKE_TASK_RUNNING:-0}" = 1 ]; then exit 75; fi
    echo "$tok $((now + ttl))" > "$BOX/lock"
    exit 0 ;;
  start)
    [ "${FAKE_STEAL_LOCK:-0}" = 1 ] && echo "thief 9999999999" > "$BOX/lock"
    exit 0 ;;
  cleanup)
    if [ -f "$BOX/lock" ]; then
      read -r owner _ < "$BOX/lock"
      if [ "$owner" = "$tok" ]; then rm -f "$BOX/lock"; echo removed > "$BOX/cleanup-result"; else echo left > "$BOX/cleanup-result"; fi
    fi
    exit 0 ;;
  poll)
    [ "${FAKE_POLL_FAIL:-0}" = 1 ] && { echo "ssh: connection reset" >&2; exit 255; }
    p=$(cat "$REC/polls" 2>/dev/null || echo 0); p=$((p + 1)); echo "$p" > "$REC/polls"
    if [ "${FAKE_DONE_LINE:-DONE:0}" != never ] && [ "$p" -gt "${FAKE_PENDING_POLLS:-1}" ]; then
      printf '%s\r\n' "${FAKE_DONE_LINE:-DONE:0}"
    else
      printf 'PENDING\r\n'
    fi ;;
  log) [ "${FAKE_LOG_BOM:-0}" = 1 ] && printf '\357\273\277'; printf 'fake job log line\r\n' ;;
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
  unset FAKE_LOG_BOM FAKE_SSH_FAIL FAKE_BEGIN_RC FAKE_PENDING_POLLS FAKE_DONE_LINE FAKE_POLL_FAIL FAKE_NOW FAKE_TASK_RUNNING FAKE_NO_SESSION_DIR FAKE_STEAL_LOCK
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
if cmp -s "$TMP/expected" "$begin_stdin"; then ok "run: job text arrives byte for byte on stdin"; else bad "run: job text differs on stdin"; fi
if grep -qF -e 'quoted' "$REC"/*.args; then bad "run: job text leaked into an argument list"; else ok "run: job text is in no argument"; fi
case "$OUT" in *"fake job log line"*) ok "run: job log is printed";; *) bad "run: job log missing from stdout";; esac
seq=""; i=1; n=$(cat "$REC/n")
while [ "$i" -le "$n" ]; do seq="$seq $(cat "$REC/$i.kind")"; i=$((i + 1)); done
check "run: call order begin, start, poll, poll, log, cleanup" " begin start poll poll log cleanup" "$seq"
check "run: cleanup ran once" 1 "$(count_kind cleanup)"
check "run: normal cleanup does not stop the task" 1 "$(kind_files cleanup args | xargs grep -l -F -e '$stop=0' | wc -l | tr -d ' ')"
tok1=$(sed -n 's/.*\$tok="\([0-9a-f]*\)".*/\1/p' "$REC/$(first_no begin).args" | head -1)
tok2=$(sed -n 's/.*\$tok="\([0-9a-f]*\)".*/\1/p' "$REC/$(first_no cleanup).args" | head -1)
if [ -n "$tok1" ] && [ "$tok1" = "$tok2" ] && [ "${#tok1}" -ge 16 ]; then ok "run: begin and cleanup carry the same random token"; else bad "run: token missing or different ('$tok1' vs '$tok2')"; fi
check "run: own lock removed at the end" "removed" "$(cat "$REC/box/cleanup-result" 2>/dev/null)"
if grep -q 'secret' "$REC/$(first_no begin).args"; then ok "run: begin removes a leftover secret\\code"; else bad "run: begin leaves a leftover secret\\code"; fi
if grep -q 'Administrator@203.0.113.9' "$REC/1.args" && grep -qx 'BatchMode=yes' "$REC/1.args"; then ok "run: ssh options and Administrator@host as in win-check"; else bad "run: ssh args differ from win-check"; fi
begin_no=$(first_no begin); start_no=$(first_no start)
if [ "$begin_no" -lt "$start_no" ]; then ok "run: job written before the task starts"; else bad "run: task started before the job was written"; fi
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
check "busy: task not started" 0 "$(count_kind start)"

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
case "$jobtxt" in *'scenery.exe auth pair --registry-url https://dev.scenery.dev'*) ok "pair: job runs scenery.exe auth pair against dev";; *) bad "pair: job lacks the auth pair command";; esac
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
check "lock: refused run did not clear, start or clean up" "0 0" "$(count_kind start) $(count_kind cleanup)"
# 10b. a lock past its own deadline with the task idle is taken over.
new_case 16; mkdir -p "$REC/box"
echo "old $((NOW - 5))" > "$REC/box/lock"
FAKE_NOW=$NOW run_script "$TMP/empty" run --timeout 10 -- 'x'
check "lock: expired lock with idle task is taken over (rc 0)" 0 "$RC"
check "lock: takeover happened and the new run started" "takeover 1" "$(cat "$REC/box/takeover" 2>/dev/null) $(count_kind start)"
# 10c. an expired lock but the task still Running is refused.
new_case 17; mkdir -p "$REC/box"
echo "old $((NOW - 5))" > "$REC/box/lock"
FAKE_NOW=$NOW FAKE_TASK_RUNNING=1 run_script "$TMP/empty" run -- 'x'
check "lock: expired lock but task Running is refused (126)" 126 "$RC"
check "lock: nothing started or cleaned" "0 0" "$(count_kind start) $(count_kind cleanup)"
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
for k in poll log begin cleanup; do
  t=$(cat "$REC/$(first_no $k).args")
  case "$t" in *Recurse*) bad "$k: recursive delete";; *) ok "$k: no recursive delete";; esac
done
case "$(cat "$REC/$(first_no poll).args")$(cat "$REC/$(first_no log).args")" in *'Test-Link'*'Test-Link'*) ok "poll and log: reparse-point check before reading";; *) bad "poll/log: no reparse-point check";; esac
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

echo "---"
echo "passed: $PASS  failed: $FAIL"
[ "$FAIL" -eq 0 ]
