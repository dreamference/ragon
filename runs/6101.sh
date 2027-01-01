#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=python3.11
# Each state writer syncs its file before the file takes its name.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6101 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
# The runner's checkout is read only.
copy_source . || exit 1
cd "$fixture/source"
run_pytest 11 tests/test_atomic_state_fsync.py
finish_run
