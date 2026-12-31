#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none tools=pytest,python3.11
set -eu
repo=${RUN_REPO:-$(dirname "$0")/..}
cd "$repo"
head=$(git rev-parse HEAD)
platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
result=FAIL
if fixture=$(mktemp -d); then
    trap 'rm -rf -- "$fixture"' EXIT
    if "${RUN_PYTHON:-python3}" -m pytest -q -p no:cacheprovider --runxfail --basetemp="$fixture/pytest" \
        tests/test_ci_bubblewrap_permission.py::test_the_step_reuses_the_images_bubblewrap_profile \
        tests/test_ci_bubblewrap_permission.py::test_a_program_the_image_has_a_profile_for_gets_no_second_one \
        tests/test_ci_bubblewrap_permission.py::test_no_step_adds_a_bubblewrap_profile_without_asking_whether_it_needs_one; then
        result=PASS
    fi
fi
printf 'RUN-RESULT issue=4472 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
[ "$result" = PASS ]
