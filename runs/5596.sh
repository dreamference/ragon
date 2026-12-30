#!/usr/bin/env bash
# est_minutes=2
# needs=none
set -u
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD)
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
result=FAIL
status=1
if "${PYTHON:-.venv/bin/python}" -c 'import pexpect, pyte' &&
    [[ -n "${RAGON_STAND_IN_BIN:-}" && -x "$RAGON_STAND_IN_BIN" ]] &&
    "${PYTHON:-.venv/bin/python}" -m pytest -q -o addopts= \
        tests/test_ragon_session_with_stand_in.py::test_plain_interactive_start_has_no_cli_override_warning; then
    result=PASS
    status=0
fi
printf 'RUN-RESULT issue=5596 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
exit "$status"
