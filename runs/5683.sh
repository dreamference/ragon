#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none
# Verify both interrupted setups roll back and restart with the signal unblocked by inheritance.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5683 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
select_run_python
if ! "$RUN_PYTHON" -c 'import argon2, cryptography, numpy, pytest, requests, rich, toml, yaml' >/dev/null 2>&1; then
    prepare_run_python
fi
export PYTHONDONTWRITEBYTECODE=1
cd "$RUN_REPO"
run_pytest 2 tests/test_advisor_serve_only.py::test_a_setup_that_a_signal_cuts_off_is_undone
finish_run
