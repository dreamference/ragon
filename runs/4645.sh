#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux tools=npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 4645 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux
require_kit || exit 1

copy_source desktop ragon-rs/web
prepare_linux_desktop
npm test -- src/real-stub.test.ts -t 'says who it is, as a node without accounts' \
    --reporter=json --outputFile="$RUN_EVIDENCE/node-info.json"
check_vitest "$RUN_EVIDENCE/node-info.json" 1
test -x "$(dirname "$RAGON_GATE_APP")/resources/ragon"
RAGON_REAL_E2E=1 run_playwright browser-mention 3 'real-app-browser-mention\.e2e\.ts$'

prepare_scripted_desktop
run_playwright stand-in-login 1 'backlog-8\.e2e\.ts$' --grep 'B8: a command'
finish_run
