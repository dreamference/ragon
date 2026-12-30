#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,mac scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5629 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source desktop
cd "$fixture/source/desktop/ui"
install_js
npm test -- "src/diff.test.ts" -t "quoted_git_names_round_trip_through_review_and_hunk_edit" \
    --reporter=json --outputFile="$RUN_EVIDENCE/vitest.json"
expect_vitest_passes "$RUN_EVIDENCE/vitest.json" 1 "quoted_git_names_round_trip_through_review_and_hunk_edit"
finish_run
