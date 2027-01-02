#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5086 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
"$BASH" "$RUN_REPO/runs/test-common.bash" || exit 1
prepare_run_python || exit 1
cd "$RUN_REPO"
run_pytest 9 tests/test_run_tool_headers.py
finish_run
