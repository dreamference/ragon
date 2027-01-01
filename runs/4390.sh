#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 4390 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
prepare_run_python
copy_source .
cd "$fixture/source"
run_pytest 4 tests/test_vllm_server_start_env.py::test_failed_late_preparation_starts_neither_memory_guard
finish_run
