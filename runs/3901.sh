#!/bin/bash
# Run script for tracker #3901: a question stopped by hand with advisor_stream off ends the pair's work.
# est_minutes=3 needs=none platform=linux scope=shared kit=none
# The real front and stage runner against a stand-in stage program: no model, no GPU.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 3901 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python "tokenizers<0.24" || exit 1
# The runner's checkout is read only.
copy_source . || exit 1
cd "$fixture/source"
file=tests/test_advisor_real.py
run_pytest 4 "$file::test_advisor_cancel_stops_the_nonstreaming_pair" \
    "$file::test_advisor_cancel_stops_the_silent_pair" \
    "$file::test_advisor_stream_off_keeps_whole_answer" \
    "$file::test_the_front_refuses_bad_requests_and_reports_stage_failures"
finish_run
