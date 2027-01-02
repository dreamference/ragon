#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none tools=python3.11,jq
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
prepare_run_python
run_pytest 19 \
    tests/test_release_promotion.py::test_non_linux_skips_the_ubuntu_promotion_script_tests \
    tests/test_release_promotion.py::test_verify_private_draft \
    tests/test_release_promotion.py::test_resume_requires_one_release_at_the_proven_commit \
    tests/test_release_promotion.py::test_stage_rerun_after_a_failed_attempt_says_how_to_recover
result=PASS
