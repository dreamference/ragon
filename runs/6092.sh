#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared kit=none tools=npm
# covers: A second submit of the Move primary form sends nothing and the page follows the running move.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6092 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source desktop ragon-rs/web/policy.json
cd "$fixture/source/desktop/ui"
install_js >"$RUN_EVIDENCE/npm.log" 2>&1
npm test -- src/admin/pages/nodes/move/moveTwice.test.tsx -t '#6092' \
    --reporter=json --outputFile="$RUN_EVIDENCE/move.json"
expect_vitest_passes "$RUN_EVIDENCE/move.json" 1 '#6092'
finish_run
