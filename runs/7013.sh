#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,mac scope=shared kit=none
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=7013
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD 2>/dev/null || true)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 7013 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source desktop ragon-rs/web/policy.json ragon-rs/web/admin-rest.json
cd "$fixture/source/desktop/electron"
install_js
npm test -- src/send-queue.test.ts src/main-router.test.ts -t '#7013' --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/vitest.json"
expect_vitest_passes "$RUN_EVIDENCE/vitest.json" 22 '#7013'
cd "$fixture/source/desktop/ui"
install_js
npm test -- src/appSendWindows.test.tsx -t '#7013' --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/windows.json"
expect_vitest_passes "$RUN_EVIDENCE/windows.json" 23 '#7013'
finish_run
