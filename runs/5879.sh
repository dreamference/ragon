#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac,spark scope=shared kit=none tools=git,node,npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5879 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
test "$(git -C "$RUN_REPO" rev-parse HEAD)" = "$RUN_HEAD"
copy_source desktop
cd "$fixture/source/desktop/ui"
install_js 2>&1 | tee "$RUN_EVIDENCE/npm.log"
npm test -- src/reviewActions.test.tsx -t '#5879' \
    --reporter=json --outputFile="$RUN_EVIDENCE/review-undo.json"
expect_vitest_passes "$RUN_EVIDENCE/review-undo.json" 20 '#5879'
finish_run
