#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
cd "$RUN_REPO"
start_run 6536 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
prepare_run_python
run_pytest 2 tests/test_code_index.py::test_code_setup_refuses_non_linux
finish_run
