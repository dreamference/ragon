#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7065 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
if ! "$RUN_PYTHON" -c 'import pytest, yaml, dreamference.cli'; then
    prepare_run_python
fi
run_pytest 2 \
    'tests/test_service_port_conflicts.py::test_late_gate_fixture_rejects_an_occupied_engine_port' \
    'tests/test_service_port_conflicts.py::test_late_gate_bind_failure_leaves_existing_shared_units_enabled[late-bind]'
finish_run
