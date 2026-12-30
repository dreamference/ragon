#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared kit=none tools=git,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6230 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
prepare_run_python
cd "$RUN_REPO"
run_pytest 1 tests/test_mcp_server.py::test_open_file_without_a_companion_is_not_reported_as_opened
finish_run
