#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7062 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

cd "$RUN_REPO"
if ! "${RUN_PYTHON:-python3}" -c 'import pytest, dreamference.vllm_server'; then
    prepare_run_python
fi
run_pytest 6 tests/test_service_port_conflicts.py::test_explicit_gate_teardown_preserves_shared_units
finish_run
