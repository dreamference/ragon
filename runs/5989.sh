#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=npm
# covers: An interrupted checkout stays visibly incomplete in worktree/list after a successful retry.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5989 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source desktop ragon-rs/web || exit 1

(
    cd "$fixture/source/desktop/electron"
    npm ci --ignore-scripts --no-audit --no-fund
    npm test -- "src/worktree.test.ts" -t '#5989' --reporter=json --outputFile="$RUN_EVIDENCE/vitest.json"
    expect_vitest_passes "$RUN_EVIDENCE/vitest.json" 1 '#5989'
) > "$RUN_EVIDENCE/vitest.log" 2>&1 || { tail -n 25 "$RUN_EVIDENCE/vitest.log"; exit 1; }
finish_run
