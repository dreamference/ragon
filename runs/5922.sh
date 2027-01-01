#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=npm
# Includes temporary setup and account outages and a confirmed browser scope change.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5922 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source desktop ragon-rs/web
cd "$fixture/source/desktop/ui"
install_js >"$RUN_EVIDENCE/npm.log" 2>&1
selection="browser Workspace preferences|merges another tab.s changes from the same account key"
npm test -- src/appWorktrees.test.tsx src/prefs.test.ts --maxWorkers=4 -t "$selection" \
    --reporter=default --reporter=json --outputFile.json="$RUN_EVIDENCE/tests.json"
expect_vitest_passes "$RUN_EVIDENCE/tests.json" 20 "$selection"
finish_run
