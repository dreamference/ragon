#!/usr/bin/env bash
# Tracker #6343: a Windows Admin job task that never ran is ended after the grace (stand-in Task Scheduler).
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6343 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
copy_source . || exit 1
cd "$fixture/source"
run_pytest 1 "tests/test_admin_job_units.py::test_a_task_left_unrun_by_a_dead_caller_ends_after_the_grace" || exit 1
finish_run
