#!/usr/bin/env bash
# est_minutes=6
# needs=none
# platform=linux
# scope=shared
# kit=none
# Only the hook that a skip was meant for removes the skip file (#6178).
exec "$(dirname "$0")/advisor-crate.sh" 6178 \
    a_hook_that_did_not_see_a_press_leaves_the_file \
    a_press_that_nobody_takes_ends_no_later_consult_and_does_not_pile_up \
    adv_t2_a_skip_from_before_the_hook_does_not_end_the_consult \
    adv_t2_a_skip_pressed_before_the_request_counts \
    a_skip_ends_the_wait_of_the_session_that_asked_for_it_only
