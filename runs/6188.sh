#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=git,node,npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6188 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs/web ragon-rs/tests/fixtures ragon-rs/vectors
cd "$fixture/source/desktop/electron"
install_js
npm test -- "src/worktree.test.ts" -t '#6188' --reporter=json --outputFile="$RUN_EVIDENCE/regression.json"
expect_vitest_passes "$RUN_EVIDENCE/regression.json" 1 '#6188'
finish_run
