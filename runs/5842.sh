#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared kit=none tools=npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5842 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source desktop
cd "$fixture/source/desktop/electron"
install_js >"$RUN_EVIDENCE/npm.log" 2>&1
npm test -- src/prefs.test.ts -t '#5842' --reporter=json --outputFile="$RUN_EVIDENCE/prefs.json"
expect_vitest_passes "$RUN_EVIDENCE/prefs.json" 1 '#5842'
finish_run
