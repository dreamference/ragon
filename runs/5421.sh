#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,mac scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5421 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source desktop/ui
cd "$fixture/source/desktop/ui"
install_js >"$RUN_EVIDENCE/npm.log" 2>&1
selection='editPatch keeps CRLF when refilling an emptied file'
npm test -- src/diff.test.ts -t "$selection" \
    --reporter=json --outputFile="$RUN_EVIDENCE/refill.json"
expect_vitest_passes "$RUN_EVIDENCE/refill.json" 1 "$selection"
finish_run
