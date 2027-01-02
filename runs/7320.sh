#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
# covers: runs/1723.sh passes as silence cases grow, while zero or skipped cases fail.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 7320 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
cd "$RUN_REPO"
run_pytest 1 tests/test_run_1723_count.py || exit 1
finish_run
