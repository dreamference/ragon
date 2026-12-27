#!/usr/bin/env bash
# est_minutes=12 needs=none platform=mac scope=shared
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 3802 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source desktop ragon-rs/web
cd "$fixture/source/desktop/ui"
install_js 2>&1 | tee "$RUN_EVIDENCE/npm.log"
npm test -- src/AppApproval.test.tsx src/SyncedView.test.tsx \
    -t 'shows every field of a request|shows .* of a waiting approval' \
    --reporter=json --outputFile="$RUN_EVIDENCE/cards.json"
node - "$RUN_EVIDENCE/cards.json" <<'JS'
const { numPassedTests, numFailedTests, success } = require(process.argv[2]);
if (!success || numPassedTests !== 5 || numFailedTests !== 0) {
  throw new Error("Expected the developer card and all four synced-device cases");
}
JS

require_mac_session
: "${RUN_KIT:?}"
RUN_KIT=$(cd "$RUN_KIT" && pwd -P)
export RAGON_GATE_APP RAGON_REAL_BIN
RAGON_GATE_APP=$(mac_app)
RAGON_REAL_BIN="$(dirname "$RAGON_GATE_APP")/../Resources/ragon"
test -x "$RAGON_REAL_BIN"
unset RAGON_E2E_APP_ARGS
cd ../electron
install_js 2>&1 | tee "$RUN_EVIDENCE/electron-deps.log"
RAGON_RELEASE_GATE=1 npm test -- src/sync-host.real.test.ts \
    --reporter=json --outputFile="$RUN_EVIDENCE/sync.json"
node - "$RUN_EVIDENCE/sync.json" <<'JS'
const { numPassedTests, numFailedTests, numPendingTests, success } = require(process.argv[2]);
if (!success || numPassedTests !== 3 || numFailedTests || numPendingTests) {
  throw new Error("Expected three real sync-host cases");
}
JS
RAGON_REAL_E2E=1 npm run e2e -- 'real-gate-approval\.e2e\.ts$' --workers=1 --retries=0 \
    --output="$fixture/playwright" 2>&1 | tee "$RUN_EVIDENCE/packaged.log"
grep -Eq '^[[:space:]]+3 passed([[:space:]]|$)' "$RUN_EVIDENCE/packaged.log"
finish_run
