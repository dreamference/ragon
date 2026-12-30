#!/usr/bin/env bash
# est_minutes=3 needs=none platform=mac scope=platform-specific kit=none tools=node,npm,osascript
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5643 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
[[ $(uname -s) == Darwin ]]
copy_source desktop ragon-rs/web ragon-rs/vectors
cd "$fixture/source/desktop/electron"
install_js
npm test -- src/git.test.ts -t '#5643' --reporter=json --outputFile="$RUN_EVIDENCE/5643.json"
expect_vitest_passes "$RUN_EVIDENCE/5643.json" 1 '#5643'
finish_run
