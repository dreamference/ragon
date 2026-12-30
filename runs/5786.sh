#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac,spark scope=shared kit=none tools=git,npm
set -euo pipefail

source "${RUN_REPO:?}/runs/common.bash"
start_run 5786 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs/web ragon-rs/tests/fixtures contracts website/src/languages.json
cd "$fixture/source/desktop/ui"
install_js >"$RUN_EVIDENCE/npm.log" 2>&1
selection="bug #5786"
npm test -- src/i18n/check.test.ts src/settingsLanguage.test.tsx -t "$selection" \
    --reporter=json --outputFile="$RUN_EVIDENCE/test.json" >"$RUN_EVIDENCE/test.log" 2>&1
expect_vitest_passes "$RUN_EVIDENCE/test.json" 7 "$selection"
finish_run
