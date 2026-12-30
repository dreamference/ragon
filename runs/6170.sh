#!/bin/bash
# Run script for tracker #6170: a question to another Advisor machine ends within its limit, finding the machine included.
# est_minutes=2 needs=none platform=linux scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6170 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
# The runner's checkout is read only.
copy_source . || exit 1
cd "$fixture/source"
real=tests/test_advisor_real.py
run_pytest 6 "$real::test_offline_peer_question_ends_within_its_limit" \
    "$real::test_peer_question_ends_when_ssh_never_answers" \
    "$real::test_finding_the_peer_and_its_reply_share_one_limit" \
    "$real::test_the_check_of_an_older_pairing_is_inside_the_limit" \
    "$real::test_a_round_leaves_no_question_running_after_its_limit"
finish_run
