#!/bin/bash
# Run script for tracker #5913: a session held by its cap or home wait gets no place in the queue.
# est_minutes=4 needs=none platform=linux scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5913 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python tzlocal || exit 1
# The runner's checkout is read only.
copy_source . || exit 1
cd "$fixture/source"
placement=tests/test_group_endpoint_placement.py
run_pytest 5 tests/test_group_endpoint_placement_random.py::test_the_policy_decides_like_the_pseudocode \
    "$placement::test_a_session_held_by_the_user_cap_has_no_place_in_the_queue" \
    "$placement::test_a_request_that_waits_for_its_home_has_no_place_in_the_queue" \
    "$placement::test_a_held_request_takes_no_turn_from_its_user" \
    tests/test_front_door_gate.py::test_queue_status_distinguishes_session_cap_from_seat_wait
finish_run
