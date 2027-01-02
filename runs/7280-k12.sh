#!/usr/bin/env bash
# est_minutes=1
set -u
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
result=FAIL
if "${PYTHON:-python3}" -m pytest -q tests/test_rights_manifest.py tests/test_rights_image.py; then
    result=PASS
fi
printf 'RUN-RESULT issue=7280 result=%s platform=%s head=%s needs=none\n' "$result" "$(uname -s)" "$head"
[[ $result == PASS ]]
