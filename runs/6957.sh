#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=platform-specific
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6957 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux
cd "$RUN_REPO"
RUN_PYTHON=${RUN_PYTHON:-.venv/bin/python}
run_pytest 1 tests/test_desktop_runner_guards.py::test_desktop_proof_reports_missing_xkbcomp
finish_run
