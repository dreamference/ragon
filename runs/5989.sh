#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=npm
# covers: An interrupted creation or restore stays incomplete in worktree/list, and Settings says so in its list of worktrees.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5989 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source desktop ragon-rs/web || exit 1

# errexit is off in a group that is followed by ||, so every step says it itself.
(
    cd "$fixture/source/desktop/electron" || exit 1
    npm ci --ignore-scripts --no-audit --no-fund || exit 1
    npm test -- "src/worktree.test.ts" -t '#5989' --reporter=json --outputFile="$RUN_EVIDENCE/vitest.json" || exit 1
    expect_vitest_passes "$RUN_EVIDENCE/vitest.json" 2 '#5989' || exit 1
    cd ../ui || exit 1
    npm ci --ignore-scripts --no-audit --no-fund || exit 1
    npm test -- "src/settingscards.test.tsx" -t '#5989' --reporter=json --outputFile="$RUN_EVIDENCE/vitest-ui.json" || exit 1
    expect_vitest_passes "$RUN_EVIDENCE/vitest-ui.json" 20 '#5989' || exit 1
) > "$RUN_EVIDENCE/vitest.log" 2>&1 || { tail -n 25 "$RUN_EVIDENCE/vitest.log"; exit 1; }
finish_run
