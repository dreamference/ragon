#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5463 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
target=tests/test_night_shift.py::test_replica_idle_interval_starts_at_first_zero_request_sample
python -m pytest -q -p no:cacheprovider --basetemp "$fixture/tests" "$target" | tee "$RUN_EVIDENCE/idle-window.log"
grep -Eq '^1 passed' "$RUN_EVIDENCE/idle-window.log"
finish_run
