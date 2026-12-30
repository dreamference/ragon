#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=node,npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5669 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ide/vscode desktop/shared desktop/electron/src ragon-rs/web
cd "$fixture/source/ide/vscode"
install_js
selection='whatever ComSpec says'
npm test -- src/node.test.ts src/session.test.ts -t "$selection" \
    --reporter=json --outputFile="$RUN_EVIDENCE/shell.json"
expect_vitest_passes "$RUN_EVIDENCE/shell.json" 2 "$selection"
finish_run
