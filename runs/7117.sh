#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,mac,spark scope=shared kit=none tools=git,cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7117 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO/ragon-web-rs"
# Strict expected failure for bug #7117: an unexpected pass or an unrelated error fails.
log="$RUN_EVIDENCE/fmt.log"
status=0
cargo fmt --check > "$log" 2>&1 || status=$?
test "$status" -eq 1
grep -Eq '^Diff in .*/src/cache\.rs:' "$log"
grep -Eq '^Diff in .*/src/search\.rs:' "$log"
finish_run
