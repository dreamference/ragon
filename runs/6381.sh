#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=python3.11
# covers: Scheduled backups run again at the next slot after the clock was ahead and was set back.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6381 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux
prepare_run_python
cd "$RUN_REPO"
run_pytest 2 \
    tests/test_admin_backups.py::test_scheduled_backup_resumes_after_clock_is_set_back \
    tests/test_admin_backups.py::test_a_tick_at_the_slot_runs_although_it_is_the_first_after_the_clock_was_set_back
finish_run
