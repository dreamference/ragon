#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared tools=git,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
provided_python=${RUN_PYTHON:-}
start_run 7058 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
if [[ -z ${RAGON_E2E_RAGON:-} ]]; then
    require_kit || exit 1
    RAGON_E2E_RAGON=$(linux_launcher) || exit 1
fi
test -x "$RAGON_E2E_RAGON" || exit 1
export RAGON_E2E_RAGON PYTHONDONTWRITEBYTECODE=1
cd "$RUN_REPO"
if [[ -z $provided_python ]]; then
    prepare_run_python
fi
run_pytest 1 tests/test_sync_cli_lifecycle.py::test_sync_cli_applies_hub_actions_to_saved_session
finish_run
