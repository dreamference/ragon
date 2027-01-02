#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared kit=none tools=npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6961 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop/ui desktop/shared ragon-rs/tests/fixtures/account-text.json ragon-rs/web/static/design.css
cd "$fixture/source/desktop/ui"
install_js > "$RUN_EVIDENCE/npm.log" 2>&1
npm test -- src/account.test.ts -t '#6961' --reporter=json --outputFile="$RUN_EVIDENCE/account.json"
expect_vitest_passes "$RUN_EVIDENCE/account.json" 1 '#6961'
finish_run
