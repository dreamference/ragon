#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none tools=pytest,python3.11
set -eu
repo=${RUN_REPO:-$(dirname "$0")/..}
source "$repo/runs/common.bash" || exit 1
check_run_tools "$0" || exit 1
cd "$repo"
gate=tests/test_release_build_built_ragon_gate.py
result=FAIL
fixture=$(mktemp -d)
trap 'rm -rf -- "$fixture"' EXIT
if "${RUN_PYTHON:-python3}" -m pytest -q -p no:cacheprovider --basetemp="$fixture/pytest" \
    "$gate::test_the_scratch_fixtures_skip_on_windows_before_they_reach_for_pwd" \
    "$gate::test_the_shell_cases_skip_on_windows_before_they_write_a_stand_in" \
    "$gate::test_the_step_passes_only_when_every_test_ran"; then
    result=PASS
fi
printf 'RUN-RESULT issue=4587 result=%s platform=%s head=%s needs=none\n' \
    "$result" "${RUN_PLATFORM:-linux}" "${RUN_HEAD:-$(git rev-parse HEAD)}"
[ "$result" = PASS ]
