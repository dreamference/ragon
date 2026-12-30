#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none
# Verify Advisor setup after an earlier native rename on the same worker.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5684 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
select_run_python
if ! "$RUN_PYTHON" -c 'import argon2, cryptography, numpy, pytest, requests, rich, toml, yaml' >/dev/null 2>&1; then
    prepare_run_python
fi
export PYTHONDONTWRITEBYTECODE=1
cd "$RUN_REPO"
run_pytest 1 tests/test_advisor_serve_only.py::test_setup_turns_the_five_services_off_before_the_model_loads
finish_run
