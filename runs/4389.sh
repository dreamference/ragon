#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 4389 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
prepare_run_python
copy_source .
cd "$fixture/source"
run_pytest 4 tests/test_guard_notice_after_update.py::test_an_update_that_leaves_the_old_server_running_says_that_its_guard_is_lost
finish_run
