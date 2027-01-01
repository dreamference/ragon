#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6998 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source desktop/ui desktop/shared ragon-rs/web || exit 1
cd "$fixture/source/desktop/ui" || exit 1
install_js > "$RUN_EVIDENCE/npm.log" 2>&1 || exit 1
npm test -- src/admin/pages/accounts/AccountsPage.test.tsx -t 'bug #6998' --maxWorkers=2 --reporter=json \
    --outputFile="$RUN_EVIDENCE/form.json" > "$RUN_EVIDENCE/form.log" 2>&1 || exit 1
expect_vitest_passes "$RUN_EVIDENCE/form.json" 15 'bug #6998' || exit 1
finish_run
