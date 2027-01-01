#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac,spark scope=shared kit=none tools=git,npm
set -euo pipefail

source "${RUN_REPO:?}/runs/common.bash"
start_run 4730 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ide/vscode desktop/shared desktop/electron/src ragon-rs/web/policy.json ragon-rs/web/vectors contracts website/src/languages.json
cd "$fixture/source/ide/vscode"
install_js >"$RUN_EVIDENCE/npm.log" 2>&1
selection="#4730"
npm test -- src/node.test.ts -t "$selection" --maxWorkers=1 \
    --reporter=json --outputFile="$RUN_EVIDENCE/teardown.json" >"$RUN_EVIDENCE/teardown.log" 2>&1
expect_vitest_passes "$RUN_EVIDENCE/teardown.json" 1 "$selection"
finish_run
