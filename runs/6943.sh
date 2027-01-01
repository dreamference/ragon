#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none tools=python3.11
# covers: the two-box queue position passes when an engine begins the second answer after the held ones end.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6943 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
require_linux
prepare_run_python tzlocal
cd "$RUN_REPO"
run_pytest 1 \
    tests/test_frontdoor_two_box.py::test_queue_position_passes_when_an_engine_begins_the_second_answer_late
finish_run
