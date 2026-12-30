#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared kit=none tools=npm,node
# Preview opens the address after approval, including links from the current page.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5943 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source desktop
cd "$fixture/source/desktop/electron"
install_js > "$RUN_EVIDENCE/npm.log" 2>&1
npm test -- src/preview.test.ts -t '#5943' --reporter=json --outputFile="$RUN_EVIDENCE/preview.json"
expect_vitest_passes "$RUN_EVIDENCE/preview.json" 3 '#5943'
finish_run
