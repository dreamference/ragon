#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared kit=none tools=git,node,npm
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=5951
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD 2>/dev/null || true)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 5951 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop
(cd "$fixture/source/desktop/electron" && install_js &&
    npm test -- src/worktree.test.ts -t '#5951' --reporter=json --outputFile="$RUN_EVIDENCE/vitest.json")
expect_vitest_passes "$RUN_EVIDENCE/vitest.json" 4 '#5951'
finish_run
