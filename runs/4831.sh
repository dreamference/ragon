#!/usr/bin/env bash
# est_minutes=1
# Issue 4831: a JSONC migration of the Continue settings must keep an earlier config.json.bak.
# Runs the shared Python agent runner in a disposable home: no server, no editor, no person.
set -u
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
result=FAIL
status=1
home=$(mktemp -d) || exit 1
trap 'rm -rf -- "$home"' EXIT
if HOME="$home" USERPROFILE="$home" PYTHONPATH="$PWD" "${PYTHON:-python3}" runs/4831_fixture.py "$home"; then
    result=PASS
    status=0
fi
printf 'RUN-RESULT issue=4831 result=%s platform=%s head=%s needs=none\n' "$result" "$(uname -s)" "$head"
exit "$status"
