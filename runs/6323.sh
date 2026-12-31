#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,mac scope=shared kit=none tools=git,node,npm
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=6323
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD 2>/dev/null || true)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 6323 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source desktop ragon-rs/web/policy.json ragon-rs/web/admin-rest.json
cd "$fixture/source/desktop/electron"
install_js
npm test -- src/main-router.test.ts -t '#6323' --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/router.json"
expect_vitest_passes "$RUN_EVIDENCE/router.json" 1 '#6323'
cd "$fixture/source/desktop/ui"
install_js
npm test -- src/prefs.test.ts -t '#6323' --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/ui-prefs.json"
expect_vitest_passes "$RUN_EVIDENCE/ui-prefs.json" 1 '#6323'
finish_run
