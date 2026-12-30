#!/usr/bin/env bash
# est_minutes=1
# needs=none
set -u
cd "$(dirname "$0")/.." || exit 1
result=FAIL
"${PYTHON:-python}" -m pytest -q tests/test_logging_writer.py::test_failed_completion_summary_and_drop_reason_fields &&
    result=PASS
printf 'RUN-RESULT issue=5815 result=%s platform=%s head=%s needs=none\n' \
    "$result" "$(uname -s)-$(uname -m)" "$(git rev-parse HEAD)"
[[ "$result" == PASS ]]
