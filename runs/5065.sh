#!/usr/bin/env bash
# est_minutes=1 needs=none
cd "$(dirname "$0")/.." || exit 1
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
head=$(git rev-parse HEAD) || exit 1
result=FAIL
if "${PYTHON:-.venv/bin/python}" -m pytest -q --runxfail \
    'tests/test_service_port_conflicts.py::test_late_gate_bind_failure_leaves_existing_shared_units_enabled[late-bind]'; then
    result=PASS
fi
printf 'RUN-RESULT issue=5065 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
test "$result" = PASS
