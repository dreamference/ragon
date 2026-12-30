#!/usr/bin/env bash
# est_minutes=3 needs=none
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-5649}" RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 5649 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop/ui
cd "$fixture/source/desktop/ui"
install_js
name='Scheduled keeps Automations usable in the browser without Night Shift'
npm test -- src/ScheduledView.test.tsx -t "$name" --reporter=json --outputFile="$RUN_EVIDENCE/scheduled.json"
expect_vitest_passes "$RUN_EVIDENCE/scheduled.json" 1 "$name"
finish_run
