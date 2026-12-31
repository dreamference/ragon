#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared kit=none tools=npm
set -euo pipefail

source "${RUN_REPO:?}/runs/common.bash"
start_run 6544 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source desktop ragon-rs/web/policy.json ragon-rs/web/static/design.css
cd "$fixture/source/desktop/ui"
install_js > "$RUN_EVIDENCE/npm.log" 2>&1
npm test -- src/AppChatNavigation.test.tsx -t '#6544' --maxWorkers=1 \
    --reporter=json --outputFile="$RUN_EVIDENCE/vitest.json"
expect_vitest_passes "$RUN_EVIDENCE/vitest.json" 1 '#6544'
finish_run
