#!/usr/bin/env bash
# est_minutes=5 needs=none platform=linux scope=shared kit=none
set -euo pipefail

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-unknown}
platform=${RUN_PLATFORM:-linux}
fixture=
receipt() {
    local rc=$? result=FAIL
    if [[ -n "$fixture" ]]; then rm -rf -- "$fixture" || rc=1; fi
    if [[ "$rc" -eq 0 ]]; then result=PASS; fi
    printf 'RUN-RESULT issue=5288 result=%s platform=%s head=%s needs=none\n' \
        "$result" "$platform" "$head"
    if [[ "$rc" -ne 0 ]]; then exit 1; fi
}
trap receipt EXIT

cd "$repo"
actual=$(git rev-parse HEAD)
if [[ "$head" == unknown ]]; then head=$actual; fi
[[ "$actual" == "$head" && $(uname -s) == Linux ]]
python=${PYTHON:-"$PWD/.venv/bin/python"}
fixture=$(mktemp -d)
env -u DREAMFERENCE_VLLM_HOST HOME="$fixture" "$python" -m pytest --basetemp="$fixture/pytest" -q \
    tests/test_cluster_authority_child.py::test_child_cannot_reach_installed_root_helper \
    tests/test_cluster_door.py tests/test_frontdoor_two_box.py
