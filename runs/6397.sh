#!/usr/bin/env bash
# Tracker #6397: Admin's narrow layout works where range media queries do not (Safari 15.4).
# est_minutes=5 needs=none platform=linux,spark,mac scope=shared kit=none tools=npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6397 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source desktop/ui desktop/shared ragon-rs/web || exit 1
cd "$fixture/source/desktop/ui"
install_js 2>&1 | tee "$RUN_EVIDENCE/npm.log"
npm test -- src/admin/phoneWidth.test.tsx --reporter=json \
    --outputFile="$RUN_EVIDENCE/vitest.json" 2>&1 | tee "$RUN_EVIDENCE/vitest.log"
expect_vitest_passes "$RUN_EVIDENCE/vitest.json" 3 || exit 1
finish_run
