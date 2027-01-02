#!/usr/bin/env bash
# est_minutes=6
# needs=none
# platform=linux
# scope=shared
# kit=none
# The tests that write into .git/info pass where git's template folder does not make it (#6627).
exec "$(dirname "$0")/advisor-crate.sh" 6627 \
    a_chain_consult_that_ends_at_the_hooks_shared_limit_is_said_in_one_sentence \
    a_diff_that_outlasts_the_advisor_time_limit_ends_the_review_with_one_notice \
    a_diff_that_git_does_not_finish_ends_the_review_with_one_notice_without_the_time_limit \
    a_slow_git_and_a_slow_advisor_share_one_limit_without_the_time_limit \
    a_consult_that_ends_in_git_is_recorded_and_not_asked_again_at_the_next_failure \
    a_review_that_ends_in_git_keeps_the_last_reviewed_diff \
    a_turn_that_is_not_reviewed_never_asks_git \
    a_review_without_a_node_stays_silent_when_git_does_not_finish \
    an_inherited_deletion_is_no_change_to_review_when_its_folder_is_written \
    a_slow_git_holds_the_start_of_a_session_for_two_seconds_at_most
