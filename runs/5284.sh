#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=python3.11
# covers: the two-box scenario reads a routing log whose last line is half written.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5284 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux
prepare_run_python
cd "$RUN_REPO"
run_pytest 1 \
    tests/test_frontdoor_two_box.py::test_routing_log_keeps_complete_rows_when_the_last_row_is_still_being_written
finish_run
