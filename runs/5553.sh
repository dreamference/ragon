#!/usr/bin/env bash
# est_minutes=4 needs=none platform=linux scope=shared kit=none tools=node,npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5553 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ide/vscode ragon-rs/web ragon-rs/prompts ragon-rs/tests/fixtures ragon-rs/vectors
cd "$fixture/source/ide/vscode"
install_js
selection='the panel shows and attaches only selected editor context'
npm test -- src/extension.test.ts -t "$selection" \
    --reporter=json --outputFile="$RUN_EVIDENCE/panel.json"
expect_vitest_passes "$RUN_EVIDENCE/panel.json" 1 "$selection"
cd "$fixture/source/desktop/ui"
install_js
selection='the editor composer includes the visible context until it is turned off'
npm test -- src/AppEditor.test.tsx -t "$selection" \
    --reporter=json --outputFile="$RUN_EVIDENCE/composer.json"
expect_vitest_passes "$RUN_EVIDENCE/composer.json" 1 "$selection"
finish_run
