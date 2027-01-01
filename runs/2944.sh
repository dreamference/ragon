#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,mac scope=shared kit=none
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=2944
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 2944 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source desktop ragon-rs/web/policy.json ragon-rs/web/admin-rest.json
cd "$fixture/source/desktop/ui"
install_js
npm test -- src/appFolderPlace.test.tsx src/worktrees.test.ts -t '#2944' --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/ui.json"
expect_vitest_passes "$RUN_EVIDENCE/ui.json" 8 '#2944'
finish_run
