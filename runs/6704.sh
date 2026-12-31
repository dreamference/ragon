#!/usr/bin/env bash
# Run script: desktop/ui/src/AppApproval.test.tsx, the test of bug #6704.
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=node,npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6704 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs/web
cd "$fixture/source/desktop/ui"
install_js
npm test -- src/AppApproval.test.tsx -t '#6704' --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/vitest.json"
expect_vitest_passes "$RUN_EVIDENCE/vitest.json" 4 '#6704'
finish_run
