#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6335 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source desktop ragon-rs/web ragon-rs/vectors || exit 1
cd "$fixture/source/desktop/ui" || exit 1
install_js > "$RUN_EVIDENCE/npm.log" 2>&1 || exit 1
npm test -- src/appRevertTurn.test.tsx -t '#6335' --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/tests.json" > "$RUN_EVIDENCE/tests.log" 2>&1 || exit 1
expect_vitest_passes "$RUN_EVIDENCE/tests.json" 2 '#6335' || exit 1
cd "$fixture/source/desktop/electron" || exit 1
install_js > "$RUN_EVIDENCE/npm-electron.log" 2>&1 || exit 1
npm test -- src/main-router.test.ts -t '#6335' --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/router.json" > "$RUN_EVIDENCE/router.log" 2>&1 || exit 1
expect_vitest_passes "$RUN_EVIDENCE/router.json" 1 '#6335' || exit 1
finish_run
