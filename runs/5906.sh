#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=npm
set -euo pipefail

source "${RUN_REPO:?}/runs/common.bash"
start_run 5906 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ide/vscode ragon-rs/web contracts website/src/languages.json
cd "$fixture/source/ide/vscode"
install_js >"$RUN_EVIDENCE/npm.log" 2>&1
selection=container_panel_explains_missing_binary_and_retries
npm test -- src/extension.test.ts -t "$selection" \
    --reporter=json --outputFile="$RUN_EVIDENCE/test.json" >"$RUN_EVIDENCE/test.log" 2>&1
expect_vitest_passes "$RUN_EVIDENCE/test.json" 2 "$selection"
finish_run
