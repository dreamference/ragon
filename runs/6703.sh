#!/usr/bin/env bash
# est_minutes=4 needs=none platform=linux,spark,mac scope=shared kit=none tools=npm,git
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6703 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source desktop ragon-rs/web ragon-rs/vectors || exit 1
cd "$fixture/source/desktop/ui" || exit 1
install_js > "$RUN_EVIDENCE/npm-ui.log" 2>&1 || exit 1
npm test -- src/reviewActions.test.tsx -t '#6703' --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/tests-ui.json" > "$RUN_EVIDENCE/tests-ui.log" 2>&1 || exit 1
expect_vitest_passes "$RUN_EVIDENCE/tests-ui.json" 4 '#6703' || exit 1
finish_run
