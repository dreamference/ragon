#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared kit=none tools=npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5754 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source desktop/ui ragon-rs/web/policy.json
cd "$fixture/source/desktop/ui"
install_js > "$RUN_EVIDENCE/npm.log" 2>&1
npm test -- src/find.test.ts src/output.test.ts -t 'bug #5754' \
    --reporter=json --outputFile="$RUN_EVIDENCE/tests.json"
expect_vitest_passes "$RUN_EVIDENCE/tests.json" 2 'bug #5754'
finish_run
