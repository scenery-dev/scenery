#!/usr/bin/env bash
# win-check.sh: compile, lint or test the runner working tree on the Windows x64
# build box (scenery-wintest, x86_64-pc-windows-msvc).
#
# Usage: scripts/win-check.sh [check|clippy|test|run -- <cmd>...]
#   check (default)  cargo check --workspace --locked
#   clippy           cargo clippy --workspace --locked -- -D warnings
#   test             cargo test --workspace --lib --locked -- --test-threads=1
#   run -- <cmd>     any PowerShell command line, run in the synced tree
# Exit code is the remote command's exit code.
#
# HOST: SCENERY_WIN_HOST (ip or name), else the public IP of the running
# instance tagged Name=scenery-wintest (us-east-2; AWS_REGION overrides). The
# box is kept stopped when idle: `./devbox.sh start win` in scenery-backend/ first.
# SSH is Administrator with ~/.ssh/vh_home.pem (SCENERY_WIN_KEY overrides); the
# remote shell is Windows PowerShell. The public IP changes on every start, so
# the host key is pinned under the alias scenery-wintest instead of the IP.
#
# SYNC: like dev-push.sh, minus rsync (Windows has none). The working tree as
# git sees it (tracked + untracked, not ignored: no target/, .git or build
# output) goes over ssh as a tar stream into C:\scenery-build. Everything there
# except target\ is deleted first, so removed files do not linger; target\ is
# kept between runs, so unchanged crates are not rebuilt (tar keeps mtimes).
#
# DISK: every remote command runs with CARGO_INCREMENTAL=0 (check, clippy, test
# and run --), so target\debug\incremental never grows: that cache filled the
# box's disk once (12 GB). Unchanged crates are still reused from target\.
# shellcheck disable=SC2016  # remote PowerShell snippets are intentionally single-quoted
set -euo pipefail

MODE="${1:-check}"
case "$MODE" in
  check)  CMD='cargo check --workspace --locked' ;;
  clippy) CMD='cargo clippy --workspace --locked -- -D warnings' ;;
  test)   CMD='cargo test --workspace --lib --locked -- --test-threads=1' ;;
  run)
    shift
    [ "${1:-}" = "--" ] && shift
    [ $# -gt 0 ] || { echo "usage: $0 run -- <cmd>..." >&2; exit 2; }
    CMD="$*"
    ;;
  -h|--help) sed -n 2,10p "$0"; exit 0 ;;
  *) echo "usage: $0 [check|clippy|test|run -- <cmd>...]" >&2; exit 2 ;;
esac

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
KEY="${SCENERY_WIN_KEY:-$HOME/.ssh/vh_home.pem}"
HOST="${SCENERY_WIN_HOST:-}"
if [ -z "$HOST" ]; then
  read -r STATE HOST < <(aws ec2 describe-instances --region "${AWS_REGION:-us-east-2}" \
    --filters "Name=tag:Name,Values=scenery-wintest" "Name=instance-state-name,Values=pending,running,stopping,stopped" \
    --query 'Reservations[0].Instances[0].[State.Name,PublicIpAddress]' --output text 2>/dev/null || true) || true
  if [ -z "${STATE:-}" ] || [ "$STATE" = "None" ]; then
    echo "no scenery-wintest instance found (AWS credentials? \`aws login\`), or set SCENERY_WIN_HOST" >&2
    exit 2
  fi
  if [ "$STATE" != "running" ] || [ -z "$HOST" ] || [ "$HOST" = "None" ]; then
    echo "scenery-wintest is $STATE: run \`./devbox.sh start win\` in scenery-backend/" >&2
    exit 2
  fi
fi

rsh() {
  ssh -o BatchMode=yes -o StrictHostKeyChecking=accept-new -o HostKeyAlias=scenery-wintest \
    -o ConnectTimeout=15 -i "$KEY" "Administrator@$HOST" "$1"
}

echo ">> sync tree to $HOST:C:\\scenery-build ($(git -C "$ROOT" rev-parse --short=12 HEAD))"
(
  cd "$ROOT"
  git ls-files -z -co --exclude-standard | while IFS= read -r -d '' f; do
    if [ -e "$f" ]; then printf '%s\0' "$f"; fi
  done | COPYFILE_DISABLE=1 tar --null -T - -czf -
) | rsh '$d = "C:\scenery-build"; New-Item -ItemType Directory -Force -Path $d | Out-Null;
Get-ChildItem -Force -Path $d | Where-Object Name -ne "target" | Remove-Item -Recurse -Force;
tar -xzf - -C $d; exit $LASTEXITCODE'

echo ">> $CMD"
set +e
rsh "Set-Location C:\\scenery-build; \$env:CARGO_INCREMENTAL = '0'; \$global:LASTEXITCODE = 0; $CMD; \$ok = \$?;
if (\$LASTEXITCODE) { exit \$LASTEXITCODE }; if (-not \$ok) { exit 1 }; exit 0"
rc=$?
set -e
echo ">> exit $rc"
exit "$rc"
