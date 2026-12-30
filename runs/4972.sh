#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux kit=none hosted=true
# workflow=windows-sidecars.yml,search-service-conformance.yml
# RUN_ENGINE_SOURCE is the checked-out engine pin on a freshly provisioned Linux arm64 build host.
# RUN_FORGE_ACTIONS_ID and RUN_SEARCH_ACTIONS_ID select the two matching hosted workflow runs.
# Use --fixture for the focused source checks without a native or hosted issue receipt.
# Use --snap for a separate result on a Linux host with snap Firefox and geckodriver.
set -euo pipefail
# shellcheck source=runs/common.bash
source "${RUN_REPO:?}/runs/common.bash"
start_run 4972 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

blocked() {
    rm -rf -- "$fixture"
    trap - EXIT
    printf 'BLOCKED %s\n' "$1"
    exit 75
}
python=${RUN_PYTHON:-python3}
"$python" -c 'import pytest' >/dev/null 2>&1 || blocked 'a Python test environment with pytest is required'
[[ $RUN_PLATFORM == linux ]] || exit 1
if [[ -e $RUN_REPO/.git ]]; then
    [[ $(git -C "$RUN_REPO" rev-parse HEAD) == "$RUN_HEAD" ]] || exit 1
fi
cd "$RUN_REPO"
export PYTHONDONTWRITEBYTECODE=1
if [[ ${1:-} == --fixture ]]; then
    trap 'rm -rf -- "$fixture"' EXIT
    "$python" -m pytest -q -p no:cacheprovider --basetemp "$fixture/pytest" \
        tests/test_as_team.py tests/test_docs_commands_executed.py tests/test_conftest_guards.py \
        tests/test_ci_path_selection.py tests/test_release_check_suites.py tests/test_required_ci_jobs.py \
        tests/test_router_proof.py tests/test_sidecar_conformance_allowance.py
    "$python" -m pytest -q -p no:cacheprovider --basetemp "$fixture/snap-fixture" \
        tests/test_firefox_extension_idle.py::test_only_a_snap_launcher_that_cannot_start_skips
    exit 0
fi
if [[ ${1:-} == --snap ]]; then
    if ! command -v snap >/dev/null || ! snap list firefox >/dev/null 2>&1 || ! command -v geckodriver >/dev/null; then
        blocked 'snap Firefox and geckodriver are required for the separate idle exercise'
    fi
    trap 'rm -rf -- "$fixture"' EXIT
    "$python" -m pytest -q -rs -p no:cacheprovider --basetemp "$fixture/snap" \
        --junitxml "$RUN_EVIDENCE/snap-idle.xml" \
        tests/test_firefox_extension_idle.py::test_a_paired_firefox_stays_paired_while_no_command_comes \
        tests/test_firefox_extension_idle.py::test_a_background_page_ended_by_firefox_leaves_no_agent_window \
        > "$RUN_EVIDENCE/snap-idle.log" 2>&1
    "$python" - "$RUN_EVIDENCE/snap-idle.xml" <<'PY'
import sys
import xml.etree.ElementTree as ET

cases = list(ET.parse(sys.argv[1]).iter("testcase"))
if len(cases) != 2 or any(
    case.find("skipped") is not None
    and "snap launcher cannot start" not in (case.find("skipped").get("message") or "")
    for case in cases
):
    sys.exit("Snap report did not run both idle cases or give the expected launcher refusal")
print("Snap idle results recorded separately")
PY
    exit 0
fi
[[ $# == 0 ]] || exit 1
[[ $(uname -m) == aarch64 ]] || blocked 'fresh Linux arm64 build host is required for engine configure'
[[ -n ${RUN_ENGINE_SOURCE:-} && -f $RUN_ENGINE_SOURCE/CMakeLists.txt ]] || blocked 'the pinned engine source is required'
if ! command -v cmake >/dev/null || ! command -v ninja >/dev/null || ! command -v gh >/dev/null; then
    blocked 'cmake, ninja, and authenticated GitHub Actions receipt access are required'
fi
[[ ${RUN_FORGE_ACTIONS_ID:-} =~ ^[0-9]+$ && ${RUN_SEARCH_ACTIONS_ID:-} =~ ^[0-9]+$ ]] ||
    blocked 'matching hosted Windows sidecars and search conformance runs are required'
if [[ -e $RUN_REPO/.git ]]; then
    tree=$(git -C "$RUN_REPO" ls-tree HEAD -- ragon-engine)
    read -r mode type pin _ <<< "$tree"
    [[ $mode == 160000 && $type == commit ]] || exit 1
else
    pin=${RUN_ENGINE_HEAD:-}
    [[ $pin =~ ^[0-9a-f]{40}$ ]] || blocked 'the product archive needs its recorded engine gitlink'
fi
[[ $(git -C "$RUN_ENGINE_SOURCE" rev-parse HEAD) == "$pin" ]] || {
    echo 'Staged engine source differs from the product gitlink'
    exit 1
}
printf '%s\n' "$pin" > "$RUN_EVIDENCE/engine-head.txt"
"$python" -m pytest -q -p no:cacheprovider --basetemp "$fixture/pytest" \
    tests/test_as_team.py \
    tests/test_docs_commands_executed.py \
    tests/test_conftest_guards.py \
    tests/test_ci_path_selection.py \
    tests/test_release_check_suites.py \
    tests/test_required_ci_jobs.py \
    tests/test_router_proof.py \
    tests/test_sidecar_conformance_allowance.py \
    tests/test_firefox_extension_idle.py::test_only_a_snap_launcher_that_cannot_start_skips \
    > "$RUN_EVIDENCE/fixtures.log" 2>&1
cmake -S "$RUN_ENGINE_SOURCE" -B "$fixture/engine" -G Ninja -DRAGON_SERVE_MINI_HTTP=ON \
    > "$RUN_EVIDENCE/engine-configure.log" 2>&1
grep -Eq '^nlohmann_json_DIR:[^=]+=.+$' "$fixture/engine/CMakeCache.txt"
if grep -Eq '^nlohmann_json_DIR:[^=]+=.*-NOTFOUND$' "$fixture/engine/CMakeCache.txt"; then
    echo 'Engine configure did not resolve nlohmann_json'
    exit 1
fi

for entry in "windows-sidecars.yml:$RUN_FORGE_ACTIONS_ID" "search-service-conformance.yml:$RUN_SEARCH_ACTIONS_ID"; do
    workflow=${entry%:*}
    id=${entry#*:}
    endpoint="repos/dreamference/ragon/actions/runs/$id"
    if ! gh api "$endpoint" > "$RUN_EVIDENCE/$workflow.run.json" 2> "$RUN_EVIDENCE/$workflow.api.log" ||
        ! gh api --paginate --slurp "$endpoint/jobs?per_page=100&filter=latest" > "$RUN_EVIDENCE/$workflow.jobs.json" \
            2>> "$RUN_EVIDENCE/$workflow.api.log"; then
        blocked "hosted receipt unavailable for $workflow"
    fi
done
rc=0
"$python" "$RUN_REPO/runs/4972-hosted.py" "$RUN_EVIDENCE" "$RUN_HEAD" || rc=$?
[[ $rc != 75 ]] || blocked 'a requested hosted workflow is still running'
[[ $rc == 0 ]] || exit 1
finish_run
