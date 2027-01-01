#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac,spark scope=shared kit=none tools=git,npm,node
set -euo pipefail

source "${RUN_REPO:?}/runs/common.bash"
start_run 5218 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs/web contracts website/src/languages.json
cd "$fixture/source/desktop/electron"
install_js >"$RUN_EVIDENCE/npm-electron.log" 2>&1
npm test -- --maxWorkers=1 src/real-ragon.test.ts -t '#5218' \
    --reporter=json --outputFile="$RUN_EVIDENCE/real-ragon.json" >"$RUN_EVIDENCE/real-ragon.log" 2>&1
expect_vitest_passes "$RUN_EVIDENCE/real-ragon.json" 1 '#5218'
finish_run
