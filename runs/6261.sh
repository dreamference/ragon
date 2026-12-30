#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux kit=none scope=shared tools=npm,node
# The desktop bridge saves into the test's private store with no web server.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6261 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop/electron desktop/shared
cd "$fixture/source/desktop/electron"
npm ci --ignore-scripts --no-audit --no-fund >"$RUN_EVIDENCE/npm.log" 2>&1
name='#6261'
report="$RUN_EVIDENCE/test.json"
npm test -- src/automations.real.test.ts -t "$name" --reporter=json --outputFile="$report"
expect_vitest_passes "$report" 4 "$name"
finish_run
