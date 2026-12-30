#!/usr/bin/env bash
# est_minutes=4 needs=none platform=linux,mac scope=shared kit=none tools=npm,node
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5940 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
# The runner's checkout is read only: install and test in a copy.
copy_source desktop/electron desktop/ui desktop/shared || exit 1
cd "$fixture/source/desktop/electron"
install_js 2>&1 | tee "$RUN_EVIDENCE/npm-electron.log"
npx vitest run --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/electron.json" \
    src/environments.test.ts -t '#5940' 2>&1 | tee "$RUN_EVIDENCE/electron.log"
expect_vitest_passes "$RUN_EVIDENCE/electron.json" 2 '#5940'
finish_run
