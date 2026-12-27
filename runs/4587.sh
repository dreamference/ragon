#!/usr/bin/env bash
# est_minutes=1
set -eu
cd "$(dirname "$0")/.."
head=$(git rev-parse HEAD)
platform=$(uname -s)
gate=tests/test_release_build_built_ragon_gate.py
result=FAIL
if python -m pytest -q \
    "$gate::test_the_scratch_fixtures_skip_on_windows_before_they_reach_for_pwd" \
    "$gate::test_the_shell_cases_skip_on_windows_before_they_write_a_stand_in" \
    "$gate::test_the_step_passes_only_when_every_test_ran"; then
    result=PASS
fi
printf 'RUN-RESULT issue=4587 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
[[ $result == PASS ]]
