#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark scope=shared kit=none tools=pytest,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 4551 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
run_pytest 3 \
    tests/test_ci_skip_guards.py::test_the_adapter_step_is_green_only_without_a_skip \
    tests/test_ci_skip_guards.py::test_the_adapter_step_refuses_a_log_that_disappears \
    tests/test_ci_skip_guards.py::test_a_failed_adapter_test_fails_its_step
finish_run
