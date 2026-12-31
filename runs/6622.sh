#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared kit=none tools=node,npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6622 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop/electron desktop/shared desktop/ui ragon-rs/web
cd "$fixture/source/desktop/electron"
install_js
selection='returns a plain path for a stand-in|whatever ComSpec says'
npm test -- src/server.test.ts -t "$selection" --maxWorkers 2 --reporter=json --outputFile="$RUN_EVIDENCE/server.json"
expect_vitest_passes "$RUN_EVIDENCE/server.json" 2 "$selection"
finish_run
