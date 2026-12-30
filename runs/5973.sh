#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=npm
# covers: Hand off to the local checkout shows the detached commit when the local branch has advanced.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5973 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source desktop ragon-rs/web || exit 1

(
    cd "$fixture/source/desktop/ui"
    npm ci --ignore-scripts --no-audit --no-fund
    npm test -- "src/appWorktrees.test.tsx" -t '#5973' --reporter=json --outputFile="$RUN_EVIDENCE/vitest.json"
    expect_vitest_passes "$RUN_EVIDENCE/vitest.json" 1 '#5973'
) > "$RUN_EVIDENCE/vitest.log" 2>&1 || { tail -n 25 "$RUN_EVIDENCE/vitest.log"; exit 1; }
finish_run
