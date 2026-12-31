#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,mac scope=shared kit=none
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=6311
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD 2>/dev/null || true)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 6311 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source desktop ragon-rs/web/policy.json
cd "$fixture/source/desktop/ui"
install_js
npm test -- src/appWorktreeHandoff.test.tsx -t '#6311' --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/vitest.json"
expect_vitest_passes "$RUN_EVIDENCE/vitest.json" 2 '#6311'
finish_run
