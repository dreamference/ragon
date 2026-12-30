#!/usr/bin/env bash
# est_minutes=1 needs=none
set -uo pipefail

cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
result=FAIL
code=1
if "${RUN_PYTHON:-${PYTHON:-python3}}" -m pytest -q --runxfail \
    tests/test_mac_sidecars.py::test_install_waits_for_bootout_unload_and_reports_failures_to_stderr; then
    result=PASS
    code=0
fi
printf 'RUN-RESULT issue=6150 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
exit "$code"
