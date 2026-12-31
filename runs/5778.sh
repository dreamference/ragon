#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac,spark scope=shared kit=none tools=git,python3.11
set -euo pipefail

source "${RUN_REPO:?}/runs/common.bash"
start_run 5778 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source dreamference tests specs contracts pyproject.toml ragon-rs/tests/fixtures
prepare_run_python
cd "$fixture/source"
run_pytest 1 tests/test_front_door_gate.py::test_cancelled_unplaced_request_records_zero_model_tokens
finish_run
