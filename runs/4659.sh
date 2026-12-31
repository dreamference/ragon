#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,mac scope=shared kit=none
# The advisor files pass together, on a Mac too (issue 4659).
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
issue=${1:-4659}
[[ $issue == 4659 || $issue == 5679 ]] || exit 1
start_run "$issue" 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO" || exit 1
export PYTHONDONTWRITEBYTECODE=1
if [[ -n ${PYTHON:-} ]]; then
    python3() { command "$PYTHON" "$@"; }
else
    prepare_run_python || exit 1
fi
# The files write beside their sources, and the staged source is read-only: run in a copy.
copy_source . || exit 1
cd "$fixture/source" || exit 1

if [[ $RUN_PLATFORM == mac ]]; then
    [[ $(uname -s) == Darwin ]] || exit 1
fi
export PYTHONPATH="$PWD"
python3 -m pytest -q -rs -p no:cacheprovider --basetemp="$fixture/pytest" \
    --junitxml="$RUN_EVIDENCE/pytest.xml" \
    tests/test_advisor_command.py tests/test_advisor_serve_only.py \
    2>&1 | tee "$RUN_EVIDENCE/pytest.log" || exit 1
# The cases of this issue ran: each passed, or (they simulate Windows) said why it skipped.
python3 - "$RUN_EVIDENCE/pytest.xml" "$RUN_PLATFORM" <<'PY' || exit 1
import sys
import xml.etree.ElementTree as ET

path, platform = sys.argv[1:]
cases = {case.get("name"): case for case in ET.parse(path).findall(".//testcase")}
assert any("test_advisor_serve_only" in case.get("classname", "") for case in cases.values())
for name in (
    "test_the_simulated_windows_setup_asks_no_program_of_a_mac_host",
    "test_a_failed_windows_start_leaves_the_stage_of_another_setup_alone",
    "test_a_windows_stage_that_does_not_stop_is_told_beside_the_reason",
):
    case = cases.get(name)
    assert case is not None, f"{name} did not run"
    assert case.find("failure") is None and case.find("error") is None, f"{name} failed"
    skipped = case.find("skipped")
    if skipped is not None:
        assert platform == "mac", f"{name} skipped on {platform}"
        assert skipped.get("message", "").strip(), f"{name} skipped without a reason"
PY
finish_run
