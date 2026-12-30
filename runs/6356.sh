#!/usr/bin/env bash
# est_minutes=4 needs=none platform=linux,spark,mac scope=shared kit=none tools=npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6356 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source desktop ragon-rs/web ragon-rs/vectors || exit 1
cd "$fixture/source/desktop/electron" || exit 1
install_js > "$RUN_EVIDENCE/npm.log" 2>&1 || exit 1
npm test -- src/main-router.test.ts src/memoryfiles.test.ts -t '#6356' --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/tests.json" > "$RUN_EVIDENCE/tests.log" 2>&1 || exit 1
expect_vitest_passes "$RUN_EVIDENCE/tests.json" 6 '#6356' || exit 1
cd ../ui || exit 1
install_js > "$RUN_EVIDENCE/npm-ui.log" 2>&1 || exit 1
npm test -- src/settingscards.test.tsx -t '#6356' --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/tests-ui.json" > "$RUN_EVIDENCE/tests-ui.log" 2>&1 || exit 1
expect_vitest_passes "$RUN_EVIDENCE/tests-ui.json" 6 '#6356' || exit 1
finish_run
