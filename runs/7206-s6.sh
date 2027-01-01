#!/usr/bin/env bash
# est_minutes=3
set -u
cd -- "$(dirname -- "$0")/.." || exit 1
python=${PYTHON:-.venv/bin/python}
result=FAIL
status=1
if "$python" -m pytest -q tests/test_certificate_authority_life.py \
    tests/test_certificate_clock_node.py tests/test_certificate_interrupted.py; then
    result=PASS
    status=0
fi
printf 'RUN-RESULT issue=7206 result=%s platform=%s head=%s needs=none\n' \
    "$result" "$(uname -s | tr '[:upper:]' '[:lower:]')" "$(git rev-parse HEAD)"
exit "$status"
