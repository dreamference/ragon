#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5050 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
python3 -I "$RUN_REPO/tests/test_approval_run_scope.py"
finish_run
