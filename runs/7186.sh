#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7186 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux

cd "$RUN_REPO"
run_pytest 1 tests/test_remote_access.py::test_the_join_script_explains_the_relay_port_after_management_connects
finish_run
