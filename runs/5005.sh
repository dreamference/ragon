#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5005 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs/web ragon-rs/tests/fixtures ragon-rs/vectors
cd "$fixture/source/desktop/ui"
install_js
npm test -- src/appWorktrees.test.tsx -t '#5005' \
    --reporter=json --outputFile="$RUN_EVIDENCE/worktree.json"
expect_vitest_passes "$RUN_EVIDENCE/worktree.json" 1 '#5005'
finish_run
