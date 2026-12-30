#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared tools=git,pytest,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5823 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
if [[ -z ${RAGON_E2E_RAGON:-} ]]; then
    require_kit || exit 1
    RAGON_E2E_RAGON=$(linux_launcher) || exit 1
fi
export RAGON_BIN="$RAGON_E2E_RAGON"
cd "$RUN_REPO"
run_pytest 2 tests/test_adapter_binary.py::test_print_selects_the_requested_listed_adapter
finish_run
