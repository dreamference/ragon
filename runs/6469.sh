#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=node,npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6469 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs/web ragon-rs/tests/fixtures ragon-rs/vectors \
    contracts conformance/admin-api dreamference/admin/admin_actions.json website/src/languages.json
cd "$fixture/source/desktop/electron"
ELECTRON_SKIP_BINARY_DOWNLOAD=1 npm ci --ignore-scripts --no-audit --no-fund >"$RUN_EVIDENCE/npm.log" 2>&1
npm test -- src/ask.test.ts -t '#6469' --maxWorkers=2 \
    --reporter=default --reporter=json --outputFile.json="$RUN_EVIDENCE/vitest.json" | tee "$RUN_EVIDENCE/vitest.log"
expect_vitest_passes "$RUN_EVIDENCE/vitest.json" 1 '#6469'
finish_run
