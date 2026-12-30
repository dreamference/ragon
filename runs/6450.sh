#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=platform-specific kit=none tools=git,python3.11
# The hosted Windows supervisor drills have time for a slow machine.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6450 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
select_run_python
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, rich, argon2, cryptography, numpy' >/dev/null 2>&1; then
    prepare_run_python
fi
cd "$RUN_REPO"
run_pytest 1 tests/test_ci_rust_test_coverage.py::test_the_windows_supervisor_drills_have_time_for_a_slow_machine
finish_run
