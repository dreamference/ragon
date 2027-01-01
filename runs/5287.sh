#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none tools=python3.11
# Tracker #5287: an errored agent submits its partial patch with error status.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5287 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 1 tests/test_swe_bench.py::test_an_agent_error_still_submits_the_partial_patch
finish_run
