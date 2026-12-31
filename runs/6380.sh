#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=python3.11
# covers: Updating discovery after identity restore and retrying an incomplete refresh.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6380 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux
prepare_run_python
cd "$RUN_REPO"
run_pytest 5 \
    tests/test_primary_backup.py::test_restore_refreshes_the_installed_primary_discovery_identity \
    tests/test_primary_backup.py::test_restore_discovery_failure_keeps_the_restore_pending
finish_run
