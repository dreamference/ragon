#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6339 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source desktop ragon-rs/web ragon-rs/vectors || exit 1
cd "$fixture/source/desktop/ui" || exit 1
install_js > "$RUN_EVIDENCE/npm.log" 2>&1 || exit 1
npm test -- src/terminal.test.ts src/AppShortcuts.test.tsx -t '#6339' --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/tests.json" > "$RUN_EVIDENCE/tests.log" 2>&1 || exit 1
expect_vitest_passes "$RUN_EVIDENCE/tests.json" 9 '#6339' || exit 1
finish_run
