#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac,spark scope=shared kit=none tools=git,npm,node
set -euo pipefail

source "${RUN_REPO:?}/runs/common.bash"
start_run 4518 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs/web contracts website/src/languages.json
selection="#4518"
cd "$fixture/source/desktop/electron"
install_js >"$RUN_EVIDENCE/npm-electron.log" 2>&1
npm test -- src/main-router.test.ts -t "$selection" --maxWorkers=2 \
    --reporter=json --outputFile="$RUN_EVIDENCE/electron.json" >"$RUN_EVIDENCE/electron.log" 2>&1
expect_vitest_passes "$RUN_EVIDENCE/electron.json" 1 "$selection"
cd ../ui
install_js >"$RUN_EVIDENCE/npm-ui.log" 2>&1
npm test -- src/handoffNotice.test.tsx -t "$selection" --maxWorkers=2 \
    --reporter=json --outputFile="$RUN_EVIDENCE/ui.json" >"$RUN_EVIDENCE/ui.log" 2>&1
expect_vitest_passes "$RUN_EVIDENCE/ui.json" 1 "$selection"
finish_run
