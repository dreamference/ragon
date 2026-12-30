#!/usr/bin/env bash
# est_minutes=4 needs=none platform=linux,spark scope=shared kit=none tools=git,node,npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5826 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source desktop/electron desktop/shared ragon-rs/web/policy.json
cd "$fixture/source/desktop/electron"
install_js
npm test -- --reporter=json --outputFile="$RUN_EVIDENCE/electron.json" src/mcpb.test.ts -t 'a failed replacement keeps the working bundle' 2>&1 | tee "$RUN_EVIDENCE/electron.log"
expect_vitest_passes "$RUN_EVIDENCE/electron.json" 1 "a failed replacement keeps the working bundle"
finish_run
