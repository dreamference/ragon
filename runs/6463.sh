#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,mac scope=shared kit=none
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=6463
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD 2>/dev/null || true)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 6463 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source desktop ragon-rs/web/policy.json ragon-rs/web/admin-rest.json
cd "$fixture/source/desktop/electron"
install_js
npm test -- src/worktree.test.ts src/worktree-start.test.ts src/main-router.test.ts -t '#6463' --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/electron.json"
expect_vitest_passes "$RUN_EVIDENCE/electron.json" 18 '#6463'
cd "$fixture/source/desktop/ui"
install_js
npm test -- src/appWorktreeHandoff.test.tsx src/appWorktreeStart.test.tsx -t '#6463' --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/ui.json"
expect_vitest_passes "$RUN_EVIDENCE/ui.json" 9 '#6463'
finish_run
