#!/usr/bin/env bash
# est_minutes=3 needs=none platform=mac scope=platform-specific tools=npm
# covers: A scratch client lists an advertised node even on a Mac with a node service.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 4715 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if [[ -z ${RAGON_BIN:-} ]]; then
    require_kit
    RAGON_BIN="$RUN_KIT/bin/ragon"
fi
test -x "$RAGON_BIN"
export RAGON_BIN RAGON_RELEASE_GATE=1
unset RAGON_NODE_TEST_ISOLATED
copy_source desktop ragon-rs/web runs/apart.bash
mkdir -p "$fixture/home"
export HOME="$fixture/home" CFFIXED_USER_HOME="$fixture/home"
cd "$fixture/source/desktop/electron"
install_js 2>&1 | tee "$RUN_EVIDENCE/npm.log"
selected='lists with the real'
npm test -- src/nodes.discovery.real.test.ts --maxWorkers=1 -t "$selected" \
    --reporter=json --outputFile="$RUN_EVIDENCE/discovery.json"
expect_vitest_passes "$RUN_EVIDENCE/discovery.json" 1 "$selected"
finish_run
