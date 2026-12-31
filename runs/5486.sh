#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared
set -euo pipefail

platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
head=${RUN_HEAD:-unknown}
result=FAIL
fixture=
receipt() {
    [[ -z $fixture ]] || rm -rf -- "$fixture"
    printf 'RUN-RESULT issue=5486 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    [[ $result == PASS ]] || exit 1
}
trap receipt EXIT

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD)}
cd "$repo"
source runs/common.bash
fixture=$(mktemp -d)
RUN_EVIDENCE=$fixture
run_pytest 1 tests/test_release_promotion.py::test_stage_rerun_after_a_failed_attempt_says_how_to_recover
result=PASS
