#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,mac,spark scope=shared kit=none tools=npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5659 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source desktop/ui desktop/shared ragon-rs/src/adapter.rs
cd "$fixture/source/desktop/ui"
install_js
npm test -- src/composer.test.ts -t 'bug #5659' --reporter=json --outputFile="$RUN_EVIDENCE/composer.json"
expect_vitest_passes "$RUN_EVIDENCE/composer.json" 1 'bug #5659'
finish_run
