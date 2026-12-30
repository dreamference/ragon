#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none tools=pytest,python3.11,systemd-run
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6079 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
"${RUN_PYTHON:-python3}" -m pytest -q -p no:cacheprovider --basetemp "$fixture/tests" \
    tests/test_night_shift.py::test_runner_interrupt_stops_its_active_task \
    tests/test_night_shift.py::test_the_task_scope_enforces_the_earlier_command_limit
rc=0
timeout 15 systemd-run --user --scope --quiet -p RuntimeMaxSec=2s -p TimeoutStopSec=3s \
    bash -c 'touch "$1"; exec sleep 60' _ "$fixture/started" || rc=$?
test -f "$fixture/started"
test "$rc" -ne 0
test "$rc" -ne 124
finish_run
