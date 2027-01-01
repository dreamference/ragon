#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark scope=shared kit=release tools=npm,node
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 4708 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if [[ -n ${RUN_KIT:-} ]]; then
    require_kit
    RAGON_REAL_BIN=$(linux_launcher)
fi
test -x "${RAGON_REAL_BIN:?set RUN_KIT or name a real launcher in RAGON_REAL_BIN}"
export RAGON_REAL_BIN RAGON_BIN RAGON_REQUIRE_REAL=1 RAGON_RELEASE_GATE=1
RAGON_BIN=$RAGON_REAL_BIN
copy_source desktop ragon-rs/web contracts website/src/languages.json
cd "$fixture/source/desktop/electron"
install_js >"$RUN_EVIDENCE/npm.log" 2>&1
selection='waits for the desktop child to close during cleanup'
npm test -- src/browser-servers.real.test.ts --maxWorkers=1 -t "$selection" \
    --reporter=json --outputFile="$RUN_EVIDENCE/cleanup.json"
expect_vitest_passes "$RUN_EVIDENCE/cleanup.json" 1 "$selection"
finish_run
