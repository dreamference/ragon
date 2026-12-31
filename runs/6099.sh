#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=platform-specific kit=none tools=python3
# Exercises the Windows locking branch through an injected CRT.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6099 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 1 tests/test_file_lock.py::test_file_lock_windows_wait_retries_after_crt_timeout
finish_run
