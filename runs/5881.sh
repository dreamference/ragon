#!/usr/bin/env bash
# est_minutes=4 needs=none platform=linux,mac,spark scope=shared kit=none tools=git,npm
set -euo pipefail

source "${RUN_REPO:?}/runs/common.bash"
start_run 5881 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs/web contracts website/src/languages.json
selection="#5881"
cd "$fixture/source/desktop/electron"
install_js >"$RUN_EVIDENCE/npm-electron.log" 2>&1
npm test -- src/git.test.ts -t "$selection" \
    --reporter=json --outputFile="$RUN_EVIDENCE/git.json" >"$RUN_EVIDENCE/git.log" 2>&1
expect_vitest_passes "$RUN_EVIDENCE/git.json" 15 "$selection"
cd ../ui
install_js >"$RUN_EVIDENCE/npm-ui.log" 2>&1
npm test -- src/appFolderPlace.test.tsx -t "$selection" \
    --reporter=json --outputFile="$RUN_EVIDENCE/ui.json" >"$RUN_EVIDENCE/ui.log" 2>&1
expect_vitest_passes "$RUN_EVIDENCE/ui.json" 2 "$selection"
finish_run
