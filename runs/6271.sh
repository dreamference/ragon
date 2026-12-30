#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6271 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
if ! "$RUN_PYTHON" -c 'import pytest, dreamference.cli.dreamference_cli_controller'; then
    prepare_run_python
fi
run_pytest 1 tests/test_fleet_provision.py::test_a_new_model_without_restart_is_reported_pending
finish_run
