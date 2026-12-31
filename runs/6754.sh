#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
# covers: move-threads refuses, before it writes anything, a root that is or overlaps the owner's home, and a root that serves another account.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6754 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 7 \
    tests/test_accounts_thread_move.py::test_a_root_inside_the_owners_home_is_refused_before_anything_is_written \
    tests/test_accounts_thread_move.py::test_a_root_that_serves_another_account_is_refused
finish_run
