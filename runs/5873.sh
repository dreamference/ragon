#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared kit=none tools=npm,git
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5873 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source desktop ragon-rs/web/policy.json
cd "$fixture/source/desktop/ui"
install_js >"$RUN_EVIDENCE/npm.log" 2>&1
npm test -- src/appRevertTurn.test.tsx -t '#5873' \
    --reporter=json --outputFile="$RUN_EVIDENCE/revert.json"
expect_vitest_passes "$RUN_EVIDENCE/revert.json" 3 '#5873'
finish_run
