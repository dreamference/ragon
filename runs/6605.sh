#!/usr/bin/env bash
# est_minutes=4 needs=none platform=mac,linux scope=shared kit=none tools=node,npm
# covers: Closing the main window leaves a popped-out chat window open; the app quits when that one closes last.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6605 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop/electron desktop/shared desktop/ui ragon-rs/web
cd "$fixture/source/desktop/electron"
install_js
selection='popped-out chat window is open and quits'
npm test -- src/main-quit.test.ts -t "$selection" --reporter=json --outputFile="$RUN_EVIDENCE/main-quit.json"
expect_vitest_passes "$RUN_EVIDENCE/main-quit.json" 1 "$selection"
finish_run
