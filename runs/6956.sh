#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,mac scope=shared
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6956 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
RUN_PYTHON=${RUN_PYTHON:-.venv/bin/python}
run_pytest 6 tests/test_desk_env.py::test_python_module_pip_uses_offline_metadata_check
finish_run
