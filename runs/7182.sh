#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux scope=shared tools=cargo,docker,python3.11,rsync
# covers: The public door's rig: the page through port 443, the client's firewall, and its clean-up.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 7182 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux || exit 1
docker version > /dev/null 2>&1 || block_run 'Docker does not answer'
prepare_run_python || exit 1
cd "$RUN_REPO"
# A `serve` example built before for this head can be named by the caller.
if [[ -z ${RAGON_E2E_WEB_BIN:-} ]]; then
    RAGON_E2E_WEB_BIN=$(desktop/electron/e2e/real/build-web.sh "$PWD" "$fixture/web-build" 2> "$RUN_EVIDENCE/web-build.log")
fi
export RAGON_E2E_WEB_BIN RAGON_PUBLIC_DOOR_RIG=1
PYTHONPATH="$PWD" python3 tests/public_door_rig.py image > "$RUN_EVIDENCE/image.log" 2>&1
# With the switch set a missing part fails; run_pytest refuses a skipped case.
run_pytest 38 tests/test_public_door_rig.py
finish_run
