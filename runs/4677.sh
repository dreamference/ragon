#!/usr/bin/env bash
# est_minutes=1 needs=none
set -euo pipefail

cd "$(dirname "$0")/.."
head=$(git rev-parse HEAD)
platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)
finish() {
    local status=$? result=FAIL
    if (( status == 0 )); then result=PASS; fi
    printf 'RUN-RESULT issue=4677 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if (( status != 0 )); then exit 1; fi
}
trap finish EXIT

"${PYTHON:-python3}" -m pytest -q -p no:cacheprovider --runxfail \
    tests/test_forge_bind.py::test_forge_leaves_out_interfaces_denied_by_the_running_avahi
