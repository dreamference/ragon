#!/usr/bin/env bash
# est_minutes=1
# Verify Windows staging on the POSIX cross-packager.
set -u
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
result=FAIL
if [[ $(uname -s) == Linux ]] && python3 -m pytest -q \
    tests/test_desk_bundle_build.py::test_windows_stages_npm_packages_beside_bundled_npm \
    tests/test_desk_bundle_build.py::test_a_windows_bundle_with_any_other_link_is_refused; then
    result=PASS
fi
printf 'RUN-RESULT issue=4684 result=%s platform=%s head=%s needs=none\n' "$result" "$(uname -s)" "$head"
[[ $result == PASS ]]
