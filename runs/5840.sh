#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
# covers: a first signing key or envelope key whose write stops in the middle is made whole at the next start, and a rollover whose timetable could not be written keeps the old key listed.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5840 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 3 tests/test_accounts_key_set.py -k "test_interrupted_first_key_write_can_be_retried or test_an_interrupted_timetable_write_keeps_the_retiring_key_listed"
finish_run
