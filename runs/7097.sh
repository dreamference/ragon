#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7097 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if [[ -z ${RUN_PYTHON:-} ]]; then
    prepare_run_python
fi
cd "$RUN_REPO"
run_pytest 1 tests/test_accounts_enterprise_http.py::test_every_resolved_address_is_tried
finish_run
