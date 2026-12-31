#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,mac scope=shared kit=none tools=git,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6585 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
prepare_run_python
cd "$RUN_REPO"
run_pytest 1 tests/test_draft_answers.py::test_windows_checkout_preserves_pinned_data
finish_run
