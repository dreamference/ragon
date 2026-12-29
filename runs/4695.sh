#!/usr/bin/env bash
# est_minutes=4 needs=none platform=linux,spark,mac scope=shared kit=none
# covers: a successful Undo shows the launcher's notes about files it left in place. The window on screen is separate.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 4695 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs/web ragon-rs/tests/fixtures ragon-rs/vectors || exit 1
cd "$fixture/source/desktop/electron" || exit 1
install_js || exit 1
npm test -- src/desk-undo.test.ts -t '#4695' \
    --reporter=json --outputFile="$RUN_EVIDENCE/undo.json" || exit 1
expect_vitest_passes "$RUN_EVIDENCE/undo.json" 1 '#4695' || exit 1
finish_run
