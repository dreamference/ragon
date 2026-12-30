#!/usr/bin/env bash
# est_minutes=1
# needs=none
set -u
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD)
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
python=${PYTHON:-.venv/bin/python}
result=FAIL
if [[ $platform == linux ]] &&
    "$python" -m pytest -q tests/test_host_setup_transaction.py::test_setup_reports_a_skipped_required_sysctl; then
    result=PASS
fi
printf 'RUN-RESULT issue=6201 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
[[ $result == PASS ]]
