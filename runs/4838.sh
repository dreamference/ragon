#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none tools=pytest,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 4838 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
target=tests/test_night_shift.py::test_a_session_here_holds_up_this_machines_lane_and_not_a_replicas
"${RUN_PYTHON:-python3}" -m pytest -q -p no:cacheprovider --basetemp "$fixture/tests" "$target" | tee "$RUN_EVIDENCE/replica.log"
grep -Eq '^1 passed' "$RUN_EVIDENCE/replica.log"
finish_run
