#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none tools=pytest,python3.11
set -eu
repo=${RUN_REPO:-$(dirname "$0")/..}
cd "$repo"
head=$(git rev-parse HEAD)
platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
result=FAIL
if fixture=$(mktemp -d); then
    trap 'rm -rf -- "$fixture"' EXIT
    if "${RUN_PYTHON:-python3}" -m pytest -q -p no:cacheprovider --runxfail --basetemp="$fixture/pytest" \
        tests/test_as_team.py::test_individual_run_script_keeps_its_declared_owner; then
        result=PASS
    fi
fi
printf 'RUN-RESULT issue=5290 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
[ "$result" = PASS ]
