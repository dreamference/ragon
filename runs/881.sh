#!/usr/bin/env bash
# est_minutes=2
# Linux build-host proof for tracker #881: fail-closed Windows cloud-task admission
# (with [features] remote_sessions off and on), row4_sandbox_probe.py Windows gate,
# negative controls, and cloud task platform/gate/consumer regression suites.
set -u

cd "$(dirname "$0")/.." || exit 1
repo=$(pwd)
head=$(git rev-parse HEAD 2>/dev/null || echo unknown)
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
py=${PYTHON:-python3}
if [[ -x "$HOME/work/build/venv/bin/python" && "$py" == "python3" ]]; then
    py="$HOME/work/build/venv/bin/python"
fi

tmpdir=$(mktemp -d)
cleanup() {
    rm -rf "$tmpdir"
}
trap cleanup EXIT

result=FAIL
if (
    set -e
    HOME="$tmpdir/home" USERPROFILE="$tmpdir/home" mkdir -p "$tmpdir/home"
    HOME="$tmpdir/home" USERPROFILE="$tmpdir/home" "$py" -B scripts/cloud_proof/row4_sandbox_probe.py \
        --platform win32 --ragon "C:/tools/ragon.exe" --out "$tmpdir/row4.txt"
    grep -qx 'ROW4 PASS windows-gate proven=False refused=True' "$tmpdir/row4.txt"

    HOME="$tmpdir/home" USERPROFILE="$tmpdir/home" "$py" -B scripts/cloud_proof/row4_sandbox_probe.py \
        --platform win32 --ragon "C:/tools/ragon.exe" --dry-run --windows-evidence --out "$tmpdir/row4-dry.txt"
    grep -qx 'ROW4 DRY windows-gate proven=False refused=True' "$tmpdir/row4-dry.txt"

    "$py" -m pytest -q -x --tb=short \
        tests/test_cloud_task_platform.py \
        tests/test_cloud_node_jobs.py \
        tests/test_cloud_job_consumer.py \
        tests/test_cloud_gate_routes.py \
        tests/test_agent_work_on_primary.py::test_a_primary_on_macos_or_windows_refuses_a_cloud_task_when_it_is_sent \
        tests/test_agent_work_on_primary.py::test_the_platforms_that_refuse_a_cloud_task_are_the_ones_without_a_proven_sandbox \
        tests/test_as_team.py
); then
    result=PASS
fi

printf 'RUN-RESULT issue=881 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
[[ $result == PASS ]]
