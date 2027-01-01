#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac,spark scope=shared kit=none tools=git,node,npm
set -euo pipefail

source "${RUN_REPO:?}/runs/common.bash"
start_run 5107 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs/web contracts website/src/languages.json
cd "$fixture/source/desktop/ui"
install_js >"$RUN_EVIDENCE/npm.log" 2>&1
selection='collects Settings translations without the launcher warning'
npm test -- src/settingsLanguage.test.tsx -t "$selection" --maxWorkers 1 \
    --reporter=json --outputFile="$RUN_EVIDENCE/settings.json" >"$RUN_EVIDENCE/settings.log" 2>&1
expect_vitest_passes "$RUN_EVIDENCE/settings.json" 1 "$selection"
finish_run
