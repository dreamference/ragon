#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none
# The wiring and the checks' own failures, with stand-ins for the network and the AMD box. The
# installs on hosted machines run with the next stable release, the question on the AMD box with each RC.
set -euo pipefail

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-unknown}
platform=${RUN_PLATFORM:-linux}
fixture=
receipt() {
    local rc=$? result=FAIL
    if [[ -n "$fixture" ]]; then rm -rf -- "$fixture" || rc=1; fi
    if [[ "$rc" -eq 0 ]]; then result=PASS; fi
    printf 'RUN-RESULT issue=6884 result=%s platform=%s head=%s needs=none\n' \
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
HOME="$fixture" "$python" -m pytest --basetemp="$fixture/pytest" -q \
    tests/test_package_channels_workflow.py \
    tests/test_amd_linux_release_check.py::test_passes_and_prints_one_line \
    tests/test_amd_linux_release_check.py::test_a_server_that_lists_the_model_but_cannot_answer_fails_the_check \
    tests/test_amd_linux_release_check.py::test_a_mention_of_391_is_not_the_answer \
    tests/test_amd_linux_release_check.py::test_a_release_receipt_requires_the_installed_candidate \
    tests/test_amd_linux_release_check.py::test_the_right_answer_counts_however_the_model_writes_it
