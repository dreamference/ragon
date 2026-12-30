#!/usr/bin/env bash
# est_minutes=1 needs=none
set -u
cd "$(dirname "$0")/.." || exit 1
result=FAIL
if "${PYTHON:-python3}" -m pytest -q tests/test_admin_x15_results_2.py::test_monitor_status_reports_native_node_state; then
    result=PASS
fi
printf 'RUN-RESULT issue=6259 result=%s platform=%s head=%s needs=none\n' \
    "$result" "$(uname -s)-$(uname -m)" "$(git rev-parse HEAD)"
[[ "$result" == PASS ]]
