#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark scope=shared kit=none
# covers: consecutive drafts requests wait for the prior slot and still assert the advisor's refusal.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5603 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python 'tokenizers==0.23.3' || exit 1
copy_source . || exit 1
cd "$fixture/source"
run_pytest 12 tests/test_advisor_drafts.py::test_the_next_draft_request_waits_for_the_previous_slot \
    tests/test_advisor_drafts.py::test_a_slot_that_is_never_released_is_a_failure \
    tests/test_advisor_drafts.py::test_an_answer_that_is_no_record_is_told_with_drafts_and_ends_as_before_without
finish_run
