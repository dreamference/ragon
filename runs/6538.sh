#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
cd "$RUN_REPO"
start_run 6538 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
prepare_run_python
run_pytest 6 tests/test_night_shift_timer.py::test_night_timer_is_unsupported_off_linux
finish_run
