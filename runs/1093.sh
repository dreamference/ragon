#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none hosted=true
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
source "$RUN_REPO/runs/ci-result.bash" || exit 1
start_run 1093 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
if grep -Eq 'engine-device-ctest:|ENGINE_CI_RUNNER' "$RUN_REPO/.github/workflows/unrun-tests.yml"; then
    printf '%s\n' 'The obsolete gated device job is still present' >&2
    exit 1
fi
# The box also asks for the red half: run 51455551135 had a pin without the contracts and without a device record.
check_ci engine-chat.yml b6141ca52930df7927ebd91f4a64c43784f9dfcb \
    'Pinned server build and contract list (no GPU)|Require the engine to register exactly the required contracts' \
    "Recorded GB10 run of the pinned server|Check the hand run against this commit's pin" \
    --red \
    '51455551135|Pinned server build and contract list (no GPU)|Require the engine to register exactly the required contracts' \
    "51455551135|Recorded GB10 run of the pinned server|Check the hand run against this commit's pin" || exit 1
finish_run
