#!/usr/bin/env bash
# Run script: desktop/ui/src/AppApproval.test.tsx, the test of bug #6704.
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=git,node,npm
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-6704}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 6704 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
[[ $(git -C "$RUN_REPO" rev-parse HEAD) == "$RUN_HEAD" ]]
copy_source desktop ragon-rs/web
cd "$fixture/source/desktop/ui"
install_js
npm test -- src/AppApproval.test.tsx -t '#6704' --reporter=json --outputFile="$RUN_EVIDENCE/vitest.json"
expect_vitest_passes "$RUN_EVIDENCE/vitest.json" 4 '#6704'
finish_run
