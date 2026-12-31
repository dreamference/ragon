#!/usr/bin/env bash
# est_minutes=8 needs=none platform=mac,linux scope=shared kit=none tools=node,npm
# covers: Undo Archive brings every archived chat back when one chat's checkout cannot be restored.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6602 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop/ui desktop/shared desktop/electron ragon-rs/web
cd "$fixture/source/desktop/ui"
install_js
selection='brings every chat back when a checkout cannot be restored'
npm test -- src/appWorktrees.test.tsx -t "$selection" --reporter=json --outputFile="$RUN_EVIDENCE/6602.json"
expect_vitest_passes "$RUN_EVIDENCE/6602.json" 1 "$selection"
finish_run
