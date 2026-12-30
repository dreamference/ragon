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
        tests/test_codex_test_runner.py::test_the_overlay_replaces_an_existing_windows_long_path_snapshot; then
        result=PASS
    fi
fi
printf 'RUN-RESULT issue=4434 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
[ "$result" = PASS ]
