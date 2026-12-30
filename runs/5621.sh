#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,mac scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5621 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source desktop
cd "$fixture/source/desktop/electron"
install_js
npm test -- "src/handoff.test.ts" -t "failed_import_does_not_publish_partial_rollout" \
    --reporter=json --outputFile="$RUN_EVIDENCE/vitest.json"
expect_vitest_passes "$RUN_EVIDENCE/vitest.json" 1 "failed_import_does_not_publish_partial_rollout"
finish_run
