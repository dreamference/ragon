#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5464 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
prepare_run_python
cd "$RUN_REPO"
target=tests/test_night_shift.py::test_slow_standby_probe_does_not_start_a_task_after_window_close
run_pytest 1 "$target"
finish_run
