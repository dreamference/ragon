#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=platform-specific kit=none tools=python3.11,ssh-keygen
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7138 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if [[ -z ${RUN_PYTHON:-} ]]; then
    prepare_run_python
fi
cd "$RUN_REPO"
run_pytest 1 tests/test_guard_notice_after_update.py::test_an_update_that_starts_the_server_again_guards_it_and_says_nothing
finish_run
