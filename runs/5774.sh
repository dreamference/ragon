#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5774 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop docs/dev/desktop.md specs/DREAMFERENCE_RAGON_DESKTOP_ELECTRON.md ragon-rs/web ragon-rs/tests/fixtures
cd "$fixture/source/desktop/ui"
install_js
npm test -- src/keymap.test.ts -t '#5774' --reporter=json --outputFile="$RUN_EVIDENCE/keymap.json"
expect_vitest_passes "$RUN_EVIDENCE/keymap.json" 2 '#5774'
npm test -- src/AppChatNavigation.test.tsx -t '#5774 ' --reporter=json --outputFile="$RUN_EVIDENCE/navigation.json"
expect_vitest_passes "$RUN_EVIDENCE/navigation.json" 2 '#5774 '
finish_run
