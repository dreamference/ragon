#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared kit=none tools=node,npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6621 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop/ui desktop/shared ragon-rs/web
cd "$fixture/source/desktop/ui"
install_js
selection='opens WSL and runs actions'
npm test -- src/terminal.test.ts -t "$selection" --maxWorkers 2 --reporter=json --outputFile="$RUN_EVIDENCE/terminal.json"
expect_vitest_passes "$RUN_EVIDENCE/terminal.json" 1 "$selection"
finish_run
