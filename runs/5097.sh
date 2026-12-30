#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none
# The pytest fixtures create temporary repositories and stand-in model servers.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5097 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
prepare_run_python
cd "$RUN_REPO"
unset PYTEST_ADDOPTS
run_pytest 4 \
    tests/test_night_shift.py::test_admission_refreshes_replicas_that_wake_during_the_idle_wait \
    tests/test_night_shift.py::test_a_lane_still_in_use_gets_no_task_while_the_idle_one_takes_them \
    tests/test_night_shift.py::test_refused_admission_does_not_announce_replica_use
finish_run
