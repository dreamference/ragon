#!/usr/bin/env bash
# est_minutes=1
set -u
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
result=FAIL
# A folder of its own: the shared one of pytest can belong to another user of the host.
temp=$(mktemp -d) || exit 1
trap 'rm -rf -- "$temp"' EXIT
if TMPDIR=$temp PYTEST_DEBUG_TEMPROOT=$temp "${PYTHON:-python3}" -m pytest -q tests/test_rights_draft.py tests/test_rights_draft_bounds.py; then
    result=PASS
fi
printf 'RUN-RESULT issue=7280 result=%s platform=%s head=%s needs=none\n' "$result" "$(uname -s)" "$head"
[[ $result == PASS ]]
