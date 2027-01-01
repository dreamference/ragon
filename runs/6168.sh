#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=node,npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6168 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs/web ragon-rs/tests/fixtures ragon-rs/vectors \
    contracts conformance/admin-api dreamference/admin/admin_actions.json website/src/languages.json
cd "$fixture/source/desktop/ui"
npm ci --ignore-scripts --no-audit --no-fund >"$RUN_EVIDENCE/npm.log" 2>&1
npm test -- src/AppChatNavigation.test.tsx -t '#6168' --maxWorkers=2 \
    --reporter=default --reporter=json --outputFile.json="$RUN_EVIDENCE/vitest.json" | tee "$RUN_EVIDENCE/vitest.log"
expect_vitest_passes "$RUN_EVIDENCE/vitest.json" 1 '#6168'
finish_run
