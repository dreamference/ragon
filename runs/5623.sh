#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,mac scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5623 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source desktop ragon-rs/vectors/project-folder-names.json
cd "$fixture/source/desktop/electron"
install_js
npm test -- "src/projectfolders.test.ts" -t "failed_upload_leaves_no_partial_file" \
    --reporter=json --outputFile="$RUN_EVIDENCE/vitest.json"
expect_vitest_passes "$RUN_EVIDENCE/vitest.json" 1 "failed_upload_leaves_no_partial_file"
finish_run
