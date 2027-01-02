#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,windows scope=shared tools=python3.11,pytest
set -euo pipefail

platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
case "$platform" in mingw*|msys*|cygwin*) platform=windows ;; esac
head=${RUN_HEAD:-unknown}
result=FAIL
receipt() {
    printf 'RUN-RESULT issue=7232 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    [[ $result == PASS ]] || exit 1
}
trap receipt EXIT

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD)}
cd "$repo"
[[ $(git rev-parse HEAD) == "$head" ]]
output=$("${RUN_PYTHON:-python3}" -m pytest --runxfail -q \
    tests/test_move_primary.py::test_move_checks_an_open_primary_retirement 2>&1) || {
    printf '%s\n' "$output"
    exit 1
}
printf '%s\n' "$output"
grep -Eq '^3 passed in ' <<< "$output"
result=PASS
