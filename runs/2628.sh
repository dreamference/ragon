#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 2628 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python 'tzlocal>=5.0'
run_pytest 1 tests/test_server_start_refusals.py::test_start_waits_for_docker_to_finish_removing_the_old_engine
finish_run
