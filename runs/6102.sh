#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,mac scope=shared kit=none tools=python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6102 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
select_run_python || exit 1
export PYTHONDONTWRITEBYTECODE=1
# Read in place: run_pytest turns the cache off and keeps its files in the fixture.
cd "$RUN_REPO"
run_pytest 1 tests/test_node.py::test_set_model_refuses_when_runner_lock_held
finish_run
