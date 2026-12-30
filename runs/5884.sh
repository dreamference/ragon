#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared kit=none tools=npm,git
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5884 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source desktop
cd "$fixture/source/desktop/ui"
install_js >"$RUN_EVIDENCE/npm.log" 2>&1
npm test -- src/ReviewPane.test.tsx -t '#5884' \
    --reporter=json --outputFile="$RUN_EVIDENCE/review.json"
expect_vitest_passes "$RUN_EVIDENCE/review.json" 2 '#5884'
finish_run
