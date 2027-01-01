#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11,sha256sum
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6700 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
prepare_run_python
run_pytest 1 tests/test_forge_native.py::test_stage_refuses_an_unknown_target_a_missing_forgejo_and_a_wrong_zip_sum
finish_run
