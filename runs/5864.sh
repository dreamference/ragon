#!/usr/bin/env bash
# Run script for tracker #5864: the AMD Linux release check holds no temporary directory during preflight.
# est_minutes=2 needs=none platform=linux kit=none tools=flock
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5864 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source . || exit 1
cd "$fixture/source"
prepare_run_python || exit 1
run_pytest 1 'tests/test_amd_linux_release_check.py::test_a_signal_at_any_stage_leaves_nothing_behind[preflight-HUP-group]'
finish_run
