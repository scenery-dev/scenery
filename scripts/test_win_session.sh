#!/usr/bin/env bash
# test_win_session.sh: tests scripts/win-session.sh against a fake `ssh` (and a
# fake `aws`) placed first on PATH. Nothing here touches the network or AWS.
# The fake records every argument and all stdin of every call, so the tests can
# assert what travelled where (in particular that the pairing code is on stdin
# only). Bash 3.2 compatible.
set -u

HERE="$(cd "$(dirname "$0")" && pwd)"
SCRIPT="$HERE/win-session.sh"
TMP="$(mktemp -d "${TMPDIR:-/tmp}/win-session-test.XXXXXX")"
trap 'rm -rf "$TMP"' EXIT
mkdir -p "$TMP/bin"
PASS=0
FAIL=0

# Fake ssh. Remote commands carry a "scn:<kind>" marker comment, which the
# fake uses to tell the calls apart. Knobs (env): FAKE_SSH_FAIL, FAKE_BEGIN_RC,
# FAKE_PENDING_POLLS, FAKE_DONE_LINE ("never" = stays pending).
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
case "$kind" in
  begin) exit "${FAKE_BEGIN_RC:-0}" ;;
  poll)
    p=$(cat "$REC/polls" 2>/dev/null || echo 0); p=$((p + 1)); echo "$p" > "$REC/polls"
    if [ "${FAKE_DONE_LINE:-DONE:0}" != never ] && [ "$p" -gt "${FAKE_PENDING_POLLS:-1}" ]; then
      printf '%s\r\n' "${FAKE_DONE_LINE:-DONE:0}"
    else
      printf 'PENDING\r\n'
    fi ;;
  log) printf 'fake job log line\r\n' ;;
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
  unset FAKE_SSH_FAIL FAKE_BEGIN_RC FAKE_PENDING_POLLS FAKE_DONE_LINE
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
first_no() { local f; f=$(kind_files "$1" kind | head -1); f=${f%.kind}; echo "${f##*/}"; }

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
check "run: begin, start, poll+, log, cleanup order" "begin start" "$(for k in begin start; do [ "$(count_kind $k)" = 1 ] && printf '%s ' $k; done | sed 's/ $//')"
check "run: cleanup ran once" 1 "$(count_kind cleanup)"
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
check "run: task stopped on timeout" 1 "$(grep -l 'Stop-ScheduledTask' "$REC"/*.args | wc -l | tr -d ' ')"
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

echo "---"
echo "passed: $PASS  failed: $FAIL"
[ "$FAIL" -eq 0 ]
