#!/bin/bash
# Verifies Desktop attachment limits and retry with a 200 MiB disk-backed fixture.
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=node,npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6120 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source desktop ragon-rs/web ragon-rs/tests/fixtures ragon-rs/vectors \
    contracts conformance/admin-api dreamference/admin/admin_actions.json website/src/languages.json
cd "$fixture/source/desktop/ui"
export RAGON_OVERSIZE_ATTACHMENT="$fixture/oversized.csv"
node -e 'const fs = require("node:fs"); const file = process.argv[1]; fs.writeFileSync(file, "name,quantity\n"); fs.truncateSync(file, 200 * 1024 * 1024)' "$RAGON_OVERSIZE_ATTACHMENT"
npm ci --ignore-scripts --no-audit --no-fund >"$RUN_EVIDENCE/npm.log" 2>&1
npm test -- src/bridge.test.ts src/appSignedOut.test.tsx -t '#6120' --maxWorkers=2 \
    --reporter=default --reporter=json --outputFile.json="$RUN_EVIDENCE/vitest.json" | tee "$RUN_EVIDENCE/vitest.log"
expect_vitest_passes "$RUN_EVIDENCE/vitest.json" 12 '#6120'
finish_run
