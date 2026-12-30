#!/usr/bin/env bash
# est_minutes=4 needs=none platform=linux scope=shared tools=npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6147 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop/ui desktop/shared ragon-rs contracts dreamference
cd "$fixture/source/desktop/ui"
install_js
pattern='opens the queued'
npm test -- src/admin/pages/nodes/table/nodesTable.test.tsx -t "$pattern" --maxWorkers=2 \
    --reporter=json --outputFile="$RUN_EVIDENCE/vitest.json"
expect_vitest_passes "$RUN_EVIDENCE/vitest.json" 2 "$pattern"
finish_run
