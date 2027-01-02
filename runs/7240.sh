#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,windows scope=shared tools=python3.11,pytest
set -euo pipefail

platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
case "$platform" in mingw*|msys*|cygwin*) platform=windows ;; esac
head=${RUN_HEAD:-unknown}
result=FAIL
receipt() {
    printf 'RUN-RESULT issue=7240 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    [[ $result == PASS ]] || exit 1
}
trap receipt EXIT

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD)}
cd "$repo"
[[ $(git rev-parse HEAD) == "$head" ]]
output=$("${RUN_PYTHON:-python3}" -m pytest --runxfail -q \
    tests/test_accounts_thread_move.py::test_without_proc_lsof_naming_no_holder_lets_the_move_run \
    tests/test_accounts_thread_move.py::test_without_proc_lsof_names_the_holders_and_anything_unclear_refuses 2>&1) || {
    printf '%s\n' "$output"
    exit 1
}
printf '%s\n' "$output"
grep -Eq '^5 passed in ' <<< "$output"
result=PASS
