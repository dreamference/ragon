#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared tools=git,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
provided_python=${RUN_PYTHON:-}
start_run 6531 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
if [[ -z ${RAGON_E2E_RAGON:-} ]]; then
    require_kit || exit 1
    if [[ $RUN_PLATFORM == mac ]]; then
        app=$(mac_app) || exit 1
        RAGON_E2E_RAGON="$(dirname "$app")/../Resources/ragon"
    else
        RAGON_E2E_RAGON=$(linux_launcher) || exit 1
    fi
fi
test -x "$RAGON_E2E_RAGON" || exit 1
export RAGON_E2E_RAGON RAGON_E2E_REQUIRE=1
cd "$RUN_REPO"
if [[ -z $provided_python ]]; then
    prepare_run_python
fi
run_pytest 4 tests/test_accounts_cli_binary.py
finish_run
