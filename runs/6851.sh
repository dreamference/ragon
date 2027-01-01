#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac,spark scope=shared kit=none tools=git,npm,node
set -euo pipefail

source "${RUN_REPO:?}/runs/common.bash"
start_run 6851 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs/web contracts website/src/languages.json
cd "$fixture/source/desktop/electron"
install_js >"$RUN_EVIDENCE/npm-electron.log" 2>&1
npm test -- --maxWorkers=1 src/timed.test.ts -t '#6851' \
    --reporter=json --outputFile="$RUN_EVIDENCE/timed.json" >"$RUN_EVIDENCE/timed.log" 2>&1
expect_vitest_passes "$RUN_EVIDENCE/timed.json" 3 '#6851'
finish_run
