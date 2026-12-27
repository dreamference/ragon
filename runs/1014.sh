#!/usr/bin/env bash
# est_minutes=5
# Run in a staged Linux checkout, or use --spot NUMBER CODEX_GIT_DIR to
# dispatch the same fixtures through cloud-build's arm64 run-job.
set -eu
cd "$(dirname "$0")/.."
head=$(git rev-parse HEAD)
platform="linux-$(uname -m)-fixture"
runner=(../../run-job)
if [[ $# -ne 0 ]]; then
    if [[ $# -ne 3 || $1 != --spot || ! $2 =~ ^[0-9]+$ ]]; then
        echo 'Usage: 1014.sh [--spot NUMBER CODEX_GIT_DIR]' >&2
        exit 2
    fi
    platform=linux-aarch64-fixture
    runner=(cloud-build run --on "$2" --codex "$3" "proof-1014-${head:0:12}")
fi

result=FAIL
receipt() {
    echo "RUN-RESULT issue=1014 result=$result platform=$platform head=$head needs=none"
}
trap receipt EXIT
"${runner[@]}" python 0 tests/test_as_team.py tests/test_windows_node_proof_workflow.py \
    tests/test_phone_qa.py::test_scheduled_overlay_command_passes_end_to_end_with_full_synthetic_fixtures \
    tests/test_phone_qa.py::test_scheduled_overlay_command_requires_each_independent_evidence_pillar
result=PASS
