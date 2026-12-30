#!/usr/bin/env bash
# est_minutes=1 needs=none platform=mac scope=platform-specific
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5602 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
ragon=${RAGON_BIN:-$(command -v ragon)}
mkdir -p "$fixture/home" "$fixture/ragon-home"
cd "$fixture"
git init -q
status=0
output=$(env -i HOME="$fixture/home" CODEX_HOME="$fixture/ragon-home" PATH=/usr/bin:/bin \
    "$ragon" night run 2>&1) || status=$?
printf '%s\n' "$output"
[[ $status == 2 && $output == *'Night Shift does not run locally on macOS'* && $output == *'night add --on'* ]] || exit 1
finish_run
