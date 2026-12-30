#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared kit=none tools=git,node,npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5900 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ide/vscode desktop ragon-rs contracts website/src/languages.json
(cd "$fixture/source/desktop/ui" && install_js)
cd "$fixture/source/ide/vscode"
install_js
npm test -- src/extension.test.ts -t 'bug #5900:' --maxWorkers 2 --reporter=json --outputFile="$RUN_EVIDENCE/test.json"
expect_vitest_passes "$RUN_EVIDENCE/test.json" 1 'bug #5900:'
finish_run
