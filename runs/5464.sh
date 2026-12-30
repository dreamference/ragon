#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5464 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
target=tests/test_night_shift.py::test_slow_standby_probe_does_not_start_a_task_after_window_close
python -m pytest -q -p no:cacheprovider --basetemp "$fixture/tests" "$target" | tee "$RUN_EVIDENCE/window-close.log"
grep -Eq '^1 passed' "$RUN_EVIDENCE/window-close.log"
finish_run
