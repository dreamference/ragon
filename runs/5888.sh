#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=npm
set -euo pipefail

source "${RUN_REPO:?}/runs/common.bash"
start_run 5888 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs/web contracts website/src/languages.json
cd "$fixture/source/desktop/ui"
install_js >"$RUN_EVIDENCE/npm.log" 2>&1
selection=ide_folderless_send_keeps_work_and_draft
npm test -- src/AppEditor.test.tsx -t "$selection" \
    --reporter=json --outputFile="$RUN_EVIDENCE/test.json" >"$RUN_EVIDENCE/test.log" 2>&1
expect_vitest_passes "$RUN_EVIDENCE/test.json" 1 "$selection"
finish_run
