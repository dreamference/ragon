#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=platform-specific kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6946 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
if ! "$RUN_PYTHON" -c 'import pytest, yaml, dreamference.cli'; then
    prepare_run_python
fi
run_pytest 1 tests/test_release_check_suites.py::test_admin_primary_home_fits_the_door_socket
finish_run
