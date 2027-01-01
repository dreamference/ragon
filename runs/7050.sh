#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared kit=none tools=node,npm
# Exercise cleanup of the stopping-child fixture with a sharing violation.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7050 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop/electron desktop/shared desktop/ui ragon-rs/web
cd "$fixture/source/desktop/electron"
install_js
selection='transient sharing violation'
npm test -- src/server.test.ts -t "$selection" --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/7050.json"
expect_vitest_passes "$RUN_EVIDENCE/7050.json" 1 "$selection"
finish_run
