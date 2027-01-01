#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared kit=none tools=npm,node
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5158 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop/electron desktop/ui desktop/shared
cd "$fixture/source/desktop/electron"
npm ci --no-audit --no-fund > "$RUN_EVIDENCE/npm.log" 2>&1 ||
    { tail -n 25 "$RUN_EVIDENCE/npm.log"; exit 1; }
npm test -- src/real-ragon-selection.test.ts --reporter=json --outputFile="$RUN_EVIDENCE/5158.json"
expect_vitest_passes "$RUN_EVIDENCE/5158.json" 3
finish_run
