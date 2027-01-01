#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=platform-specific
set -eu

platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
if [[ $platform == darwin ]]; then platform=mac; fi
head=${RUN_HEAD:-unknown}
receipt() {
    local status=$? result=FAIL
    if [[ $status == 0 ]]; then result=PASS; else status=1; fi
    printf 'RUN-RESULT issue=6957 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    exit "$status"
}
trap receipt EXIT

cd "${RUN_REPO:-$(dirname "$0")/..}"
head=${RUN_HEAD:-$(git rev-parse HEAD)}
"${RUN_PYTHON:-.venv/bin/python}" -m pytest -q \
    tests/test_desktop_runner_guards.py::test_desktop_proof_reports_missing_xkbcomp
