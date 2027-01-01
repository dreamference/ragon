#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux,mac,spark scope=shared kit=none tools=git,npm
set -euo pipefail

source "${RUN_REPO:?}/runs/common.bash"
start_run 5206 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop/electron desktop/shared ragon-rs/web contracts website/src/languages.json
cd "$fixture/source/desktop/electron"
install_js >"$RUN_EVIDENCE/npm-electron.log" 2>&1
selection='after a resume that (refused|timed out)'
npm test -- src/handoff.test.ts -t "$selection" --maxWorkers=1 \
    --reporter=json --outputFile="$RUN_EVIDENCE/handoff.json" >"$RUN_EVIDENCE/handoff.log" 2>&1
# Two resume outcomes, two pending-work states, seven file roles, and nine index/folder states.
expect_vitest_passes "$RUN_EVIDENCE/handoff.json" 252 "$selection"
finish_run
