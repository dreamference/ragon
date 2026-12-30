#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=git,node,npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6141 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs/web ragon-rs/tests/fixtures ragon-rs/vectors
cd "$fixture/source/desktop/electron"
install_js
npm test -- "src/git.test.ts" -t '#6141' --reporter=json --outputFile="$RUN_EVIDENCE/regression.json"
expect_vitest_passes "$RUN_EVIDENCE/regression.json" 1 '#6141'
cd "$fixture/source/desktop/ui"
install_js
npm test -- src/ReviewPaneGit.test.tsx -t '#6141' --reporter=json --outputFile="$RUN_EVIDENCE/review.json"
expect_vitest_passes "$RUN_EVIDENCE/review.json" 1 '#6141'
finish_run
