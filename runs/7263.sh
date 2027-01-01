#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=npm,git
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7263 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source desktop ragon-rs/web
cd "$fixture/source/desktop/ui"
install_js >"$RUN_EVIDENCE/npm.log" 2>&1
selection='#7263:'
npm test -- src/appWorktreeStart.test.tsx --maxWorkers=2 -t "$selection" \
    --reporter=default --reporter=json --outputFile.json="$RUN_EVIDENCE/tests.json"
expect_vitest_passes "$RUN_EVIDENCE/tests.json" 2 "$selection"
finish_run
