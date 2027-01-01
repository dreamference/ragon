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
    a_new_user_task_can_quote_a_complete_runtime_fragment
