#!/usr/bin/env bash
# est_minutes=1 needs=none
set -u
cd "$(dirname "$0")/.." || exit 1
result=FAIL
if "${PYTHON:-python3}" -m pytest -q tests/test_cloud_task_endings.py::test_non_utf8_stdout_in_setup_or_exec_does_not_fail_zero_exit_step \
    tests/test_cloud_task_endings.py::test_non_utf8_cloud_diff_reports_its_encoding_error; then
    result=PASS
fi
printf 'RUN-RESULT issue=6210 result=%s platform=%s head=%s needs=none\n' \
    "$result" "$(uname -s)-$(uname -m)" "$(git rev-parse HEAD)"
[[ "$result" == PASS ]]
