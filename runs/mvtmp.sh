#!/usr/bin/env bash
# Account root writes create a fresh temporary file for each publication.
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11,git
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 0 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 2 tests/test_accounts_thread_move.py::test_account_root_writes_use_fresh_temporary_files
finish_run
