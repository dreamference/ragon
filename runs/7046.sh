#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared kit=none tools=npm
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-7046}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 7046 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop/ui desktop/shared ragon-rs/web/policy.json
cd "$fixture/source/desktop/ui"
install_js > "$RUN_EVIDENCE/npm.log" 2>&1
selection='#7046'
npm test -- src/settingscards.test.tsx -t "$selection" --reporter=json --outputFile="$RUN_EVIDENCE/result.json"
expect_vitest_passes "$RUN_EVIDENCE/result.json" 1 "$selection"
finish_run
