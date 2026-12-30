#!/usr/bin/env bash
# est_minutes=1 needs=none
set -u
cd "$(dirname "$0")/.." || exit 1
result=FAIL
if "${PYTHON:-python3}" -m pytest -q tests/test_node.py::test_set_model_refuses_when_runner_lock_held; then
    result=PASS
fi
printf 'RUN-RESULT issue=6102 result=%s platform=%s head=%s needs=none\n' \
    "$result" "$(uname -s)-$(uname -m)" "$(git rev-parse HEAD)"
[[ "$result" == PASS ]]
