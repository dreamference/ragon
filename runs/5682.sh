#!/usr/bin/env bash
# est_minutes=2 needs=none
cd "$(dirname "$0")/.." || exit 1
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
head=$(git rev-parse HEAD) || exit 1
result=FAIL
if "${PYTHON:-.venv/bin/python}" -m pytest -q --runxfail \
    tests/test_service_port_conflicts.py::test_gmail_port_hold_matches_the_listener \
    tests/test_service_port_conflicts.py::test_advisor_ports_fit_together \
    "tests/test_service_port_conflicts.py::test_occupied_second_port[advisor-link]"; then
    result=PASS
fi
printf 'RUN-RESULT issue=5682 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
test "$result" = PASS
