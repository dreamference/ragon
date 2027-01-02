#!/usr/bin/env bash
# est_minutes=1
set -u
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
result=FAIL
if "${PYTHON:-python3}" -m pytest -q tests/test_rights_inputs.py tests/test_rights_inputs_closed.py tests/test_rights_manifest.py tests/test_rights_night.py &&
    "${PYTHON:-python3}" scripts/rights_inputs.py inventory; then
    result=PASS
fi
printf 'RUN-RESULT issue=7280 result=%s platform=%s head=%s needs=none\n' "$result" "$(uname -s)" "$head"
[[ $result == PASS ]]
