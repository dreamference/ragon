#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6996 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux
prepare_run_python
cd "$RUN_REPO"
run_pytest 1 tests/test_accounts_thread_move.py::test_a_refused_restore_keeps_a_wal_written_after_staging
finish_run
