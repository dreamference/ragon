#!/usr/bin/env bash
# est_minutes=3 needs=none platform=mac scope=platform-specific tools=npm,openssl
# covers: A scratch sync client pairs to the fixture hub even on a Mac with a node service.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 4716 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if [[ -z ${RAGON_REAL_BIN:-} ]]; then
    require_kit
    RAGON_REAL_BIN="$RUN_KIT/bin/ragon"
fi
test -x "$RAGON_REAL_BIN"
export RAGON_REAL_BIN RAGON_RELEASE_GATE=1
copy_source desktop ragon-rs/web runs/apart.bash
mkdir -p "$fixture/home"
export HOME="$fixture/home" CFFIXED_USER_HOME="$fixture/home"
cd "$fixture/source/desktop/electron"
install_js 2>&1 | tee "$RUN_EVIDENCE/npm.log"
npm test -- src/sync-host.real.test.ts --maxWorkers=1 \
    --reporter=json --outputFile="$RUN_EVIDENCE/sync-host.json"
expect_vitest_passes "$RUN_EVIDENCE/sync-host.json" 3
finish_run
