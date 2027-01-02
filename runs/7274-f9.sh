#!/usr/bin/env bash
# est_minutes=1
set -u
cd -- "$(dirname -- "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
platform="$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)"
result=FAIL
tmp=$(mktemp -d) || exit 1
trap 'rm -rf -- "$tmp"' EXIT
# Linux only: elsewhere the cases that run the workflow's steps are skipped, which proves nothing.
if [[ "$(uname -s)" == Linux ]] &&
    "${PYTHON:-python3}" -m pytest -q --basetemp "$tmp/pytest" tests/test_release_programs.py; then
    result=PASS
fi
printf 'RUN-RESULT issue=7274 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
[[ "$result" == PASS ]]
