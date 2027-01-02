#!/usr/bin/env bash
# est_minutes=2
# The parts of the release check and their join (piece F12): offline, on a checkout with the test packages.
set -u
cd -- "$(dirname -- "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
platform="$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)"
result=FAIL
tmp=$(mktemp -d) || exit 1
trap 'rm -rf -- "$tmp"' EXIT
# tests/test_suite_parts_workflow.py runs the workflow's own steps, attempt after attempt, with stand-ins for the host,
# the machine and the suites: what runs again, what the join refuses, and what stops the list of parts.
if "${PYTHON:-python3}" -m pytest -q --basetemp "$tmp/pytest" \
    tests/test_suite_parts.py tests/test_suite_parts_workflow.py tests/test_release_check_steps.py
then
    result=PASS
fi
printf 'RUN-RESULT issue=7274 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
[[ "$result" == PASS ]]
