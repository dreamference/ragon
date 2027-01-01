#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none
set -euo pipefail

platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
head=${RUN_HEAD:-unknown}
result=FAIL
receipt() {
    printf 'RUN-RESULT issue=7226 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    [[ $result == PASS ]] || exit 1
}
trap receipt EXIT

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD)}
cd "$repo"
"${RUN_PYTHON:-python3}" -m pytest --runxfail -q \
    tests/test_promotion_checksums.py::test_the_stage_step_misses_no_file_of_the_last_release
result=PASS
