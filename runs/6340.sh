#!/bin/bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6340 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if [[ -z ${RUN_PYTHON:-} ]]; then
    prepare_run_python
fi
cd "$RUN_REPO"
run_pytest 8 tests/test_gmail_service_refusals.py::test_writes_refuse_an_unavailable_first_account \
    tests/test_gmail_service_refusals.py::test_search_reports_account_with_failed_refresh
finish_run
