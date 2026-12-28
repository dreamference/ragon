#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none tools=pytest,python3.11
# covers: the install step's test does not fail with a broken pipe when the machine is busy.
set -eu
repo=${RUN_REPO:-$(dirname "$0")/..}
source "$repo/runs/common.bash" || exit 1
check_run_tools "$0" || exit 1
cd "$repo"
result=FAIL
fixture=$(mktemp -d)
trap 'rm -rf -- "$fixture"' EXIT
if "${RUN_PYTHON:-python3}" -m pytest -q -p no:cacheprovider --basetemp="$fixture/pytest" \
    tests/test_release_build_code_index_gate.py; then
    result=PASS
fi
printf 'RUN-RESULT issue=4471 result=%s platform=%s head=%s needs=none\n' \
    "$result" "${RUN_PLATFORM:-linux}" "${RUN_HEAD:-$(git rev-parse HEAD)}"
[ "$result" = PASS ]
