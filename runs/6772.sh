#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
# covers: an undone or rolled back thread move leaves none of its index lines in the root and keeps the root's own.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6772 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 4 \
    tests/test_accounts_thread_move.py::test_an_undone_move_takes_its_index_lines_out_of_the_root
finish_run
