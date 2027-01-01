#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac,spark scope=shared kit=none tools=git,npm
set -euo pipefail

source "${RUN_REPO:?}/runs/common.bash"
start_run 7064 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs/web ragon-rs/tests/fixtures ragon-rs/vectors contracts
cd "$fixture/source/desktop/electron"
install_js >"$RUN_EVIDENCE/npm.log" 2>&1
selection='bug #7064|bug #6620'
npm test -- src/automations.test.ts -t "$selection" --maxWorkers=2 \
    --reporter=json --outputFile="$RUN_EVIDENCE/test.json" >"$RUN_EVIDENCE/test.log" 2>&1
expect_vitest_passes "$RUN_EVIDENCE/test.json" 2 "$selection"
finish_run
