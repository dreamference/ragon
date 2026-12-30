#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5640 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
prepare_run_python
copy_source dreamference tests setup.py pyproject.toml
cd "$fixture/source"
run_pytest 1 tests/test_night_shift.py::test_clean_enable_names_usable_scheduler_start
finish_run
