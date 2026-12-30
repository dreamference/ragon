#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared tools=git,pytest,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5827 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
if [[ -z ${RAGON_E2E_RAGON:-} ]]; then
    require_kit || exit 1
    RAGON_E2E_RAGON=$(linux_launcher) || exit 1
fi
export RAGON_E2E_RAGON RAGON_E2E_REQUIRE=1
cd "$RUN_REPO"
run_pytest 3 tests/test_ragon_refine_exec.py::test_hyphen_leading_stdin_reaches_the_doing_session
finish_run
