#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared kit=none tools=npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5904 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source desktop ragon-rs/web contracts website/src/languages.json
(cd "$fixture/source/desktop/electron" && install_js) > "$RUN_EVIDENCE/npm-electron.log" 2>&1
cd "$fixture/source/desktop/ui"
install_js > "$RUN_EVIDENCE/npm.log" 2>&1
npm test -- src/TerminalView.test.tsx src/terminal.test.ts src/AppShortcuts.test.tsx -t '#5904' \
    --reporter=json --outputFile="$RUN_EVIDENCE/terminal.json"
expect_vitest_passes "$RUN_EVIDENCE/terminal.json" 3 '#5904' || exit 1
finish_run
