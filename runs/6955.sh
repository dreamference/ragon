#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,mac scope=shared
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6955 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
RUN_PYTHON=${RUN_PYTHON:-.venv/bin/python}
run_pytest 2 tests/test_accounts_admin.py::test_accounts_admin_reset_key_export_import_usage
finish_run
