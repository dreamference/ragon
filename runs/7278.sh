#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7278 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop/electron desktop/shared
cd "$fixture/source/desktop/electron"
install_js
npm test -- src/real-app-session.test.ts --maxWorkers=2 --retry=0 --reporter=json --outputFile="$RUN_EVIDENCE/files-holding.json"
expect_vitest_passes "$RUN_EVIDENCE/files-holding.json" 2
finish_run
