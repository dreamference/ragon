#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none tools=pytest
set -u
result=FAIL
if cd "${RUN_REPO:-$(dirname "$0")/..}"; then
    head=${RUN_HEAD:-$(git rev-parse HEAD)}
    if "${RUN_PYTHON:-python3}" -m pytest -q -p no:cacheprovider --runxfail \
        tests/test_model_gate_claude.py::test_a_duplicate_tool_result_is_rejected_before_forwarding; then
        result=PASS
    fi
fi
printf 'RUN-RESULT issue=5901 result=%s platform=%s head=%s needs=none\n' \
    "$result" "${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}" "${head:-unknown}"
[ "$result" = PASS ]
