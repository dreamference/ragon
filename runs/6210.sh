#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=platform-specific kit=none tools=python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6210 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
select_run_python || exit 1
export PYTHONDONTWRITEBYTECODE=1
# Read in place: run_pytest turns the cache off and keeps its files in the fixture.
cd "$RUN_REPO"
run_pytest 3 \
    tests/test_cloud_task_endings.py::test_non_utf8_stdout_in_setup_or_exec_does_not_fail_zero_exit_step \
    tests/test_cloud_task_endings.py::test_non_utf8_cloud_diff_reports_its_encoding_error
finish_run
