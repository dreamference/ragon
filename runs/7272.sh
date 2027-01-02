#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7272 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop docs/dev/desktop.md specs/DREAMFERENCE_RAGON_DESKTOP_ELECTRON.md ragon-rs/web ragon-rs/tests/fixtures
cd "$fixture/source/desktop/ui"
install_js
npm test -- src/keymap.test.ts src/AppChatNavigation.test.tsx -t '#7272' --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/shortcuts.json"
expect_vitest_passes "$RUN_EVIDENCE/shortcuts.json" 10 '#7272'
finish_run
