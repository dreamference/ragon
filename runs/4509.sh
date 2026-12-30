#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 4509 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs/web ragon-rs/tests/fixtures ragon-rs/vectors
cd "$fixture/source/desktop/ui"
install_js
npm test -- src/AppSend.test.tsx -t '#4509' \
    --reporter=json --outputFile="$RUN_EVIDENCE/first-ask.json"
expect_vitest_passes "$RUN_EVIDENCE/first-ask.json" 1 '#4509'
finish_run
