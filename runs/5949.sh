#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,mac scope=shared kit=none
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=5949
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD 2>/dev/null || true)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 5949 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source desktop
cd "$fixture/source/desktop/electron"
install_js
npm test -- src/worktree.test.ts -t '#5949' --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/vitest.json"
expect_vitest_passes "$RUN_EVIDENCE/vitest.json" 3 '#5949'
finish_run
