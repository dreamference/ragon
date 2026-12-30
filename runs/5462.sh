#!/usr/bin/env bash
# Verify that an inline citation marker cannot hide a disallowed URL.
# est_minutes=1
# needs=none
set -uo pipefail

cd "$(dirname "$0")/.." || exit 1
python=${PYTHON:-.venv/bin/python}
result=FAIL
rc=1
output=$("$python" -m pytest -q -p no:cacheprovider \
    tests/test_ask_evals.py::test_inline_marker_does_not_hide_unfetched_forbidden_bare_url 2>&1)
code=$?
printf '%s\n' "$output"
if [[ $code == 0 ]] && grep -Eq '^1 passed in ' <<<"$output"; then
    result=PASS
    rc=0
fi
printf 'RUN-RESULT issue=5462 result=%s platform=%s-%s head=%s needs=none\n' \
    "$result" "$(uname -s | tr '[:upper:]' '[:lower:]')" "$(uname -m)" "$(git rev-parse HEAD)"
exit "$rc"
