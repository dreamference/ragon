#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,mac scope=shared kit=none tools=python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6259 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
select_run_python || exit 1
export PYTHONDONTWRITEBYTECODE=1
# Read in place: run_pytest turns the cache off and keeps its files in the fixture.
cd "$RUN_REPO"
run_pytest 2 tests/test_admin_x15_results_2.py::test_monitor_status_reports_native_node_state
finish_run
