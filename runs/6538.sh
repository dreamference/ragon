#!/usr/bin/env bash
# est_minutes=1 needs=none
set -euo pipefail
cd "${RUN_REPO:-$(dirname "$0")/..}"
source runs/common.bash
start_run 6538 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
prepare_run_python
run_pytest 6 tests/test_night_shift_timer.py::test_night_timer_is_unsupported_off_linux
finish_run
