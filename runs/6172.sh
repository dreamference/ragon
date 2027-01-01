#!/usr/bin/env bash
# est_minutes=6
# needs=none
# platform=linux
# scope=shared
# kit=none
# Codex's own messages with the user role neither start a turn nor count as task text in the packet (#6172).
exec "$(dirname "$0")/advisor-crate.sh" 6172 \
    turn_start_skips_runtime_context \
    runtime_context_stays_in_the_packet_as_clipped_context \
    a_turn_that_codex_began_itself_is_reviewed_after_the_one_before_was_sent_back \
    a_new_user_task_can_quote_a_complete_runtime_fragment \
    the_recorded_origin_decides_when_a_user_sends_the_text_of_a_fragment \
    only_the_users_part_of_a_mixed_message_is_task_text \
    a_part_without_a_text_keeps_the_kinds_of_the_others_in_place \
    kinds_that_do_not_fit_the_parts_are_not_used \
    each_recorded_kind_is_the_users_or_codexs_own \
    a_context_refresh_after_a_test_run_starts_no_task_and_leaves_the_review_due \
    every_known_fragment_without_a_kind_is_context \
    a_turn_is_sent_back_once_also_after_a_message_of_codexs_own \
    a_new_turn_does_not_inherit_the_block_of_the_one_before \
    a_block_that_an_earlier_build_saved_still_counts \
    a_short_kind_list_keeps_a_users_quoted_skill \
    a_short_kind_list_keeps_runtime_prose_out_of_the_task \
    an_idless_stop_replay_after_a_refresh_keeps_the_recorded_block \
    an_idless_replay_uses_the_same_identity_as_the_callback \
    an_idless_new_turn_with_the_same_message_gets_its_review \
    a_legacy_index_is_bound_only_to_its_first_identified_turn \
    markerless_history_uses_the_index_until_an_identity_is_available
