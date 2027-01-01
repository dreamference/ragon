#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5110 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python || exit 1
run_pytest 1 tests/test_release_install.py::test_stand_in_terminal_drains_output_after_the_last_select_timeout
finish_run
