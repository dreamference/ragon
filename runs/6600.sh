#!/usr/bin/env bash
# est_minutes=6 needs=none platform=mac,linux scope=shared kit=none tools=node,npm
# covers: A turn that runs while the account cannot be read is still stopped from the window.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6600 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop/ui desktop/shared desktop/electron ragon-rs/web
cd "$fixture/source/desktop/ui"
install_js
selection='a turn that runs while it cannot be read who is signed in'
npm test -- src/appSignedOut.test.tsx -t "$selection" --reporter=json --outputFile="$RUN_EVIDENCE/6600.json"
expect_vitest_passes "$RUN_EVIDENCE/6600.json" 7 "$selection"
finish_run
