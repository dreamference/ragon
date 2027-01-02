#!/usr/bin/env bash
# est_minutes=2 needs=none platform=mac,linux scope=shared kit=none tools=node,npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5214 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop/electron desktop/shared desktop/ui ragon-rs/web ragon-rs/vectors/advisor
cd "$fixture/source/desktop/electron"
install_js
selection='through a real process'
npm test -- src/advisor.test.ts -t "$selection" --maxWorkers=1 --reporter=json --outputFile="$RUN_EVIDENCE/advisor.json"
expect_vitest_passes "$RUN_EVIDENCE/advisor.json" 3 "$selection"
finish_run
