#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=node,npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5636 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs/web ragon-rs/vectors
cd "$fixture/source/desktop/electron"
install_js
npm test -- src/automations.test.ts -t '#5636' --reporter=json --outputFile="$RUN_EVIDENCE/5636.json"
expect_vitest_passes "$RUN_EVIDENCE/5636.json" 1 '#5636'
finish_run
