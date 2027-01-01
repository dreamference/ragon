#!/usr/bin/env bash
# est_minutes=6
# needs=none
# platform=linux
# scope=shared
# kit=none
# A finding on any file that the advisor was shown is passed on (#6174).
exec "$(dirname "$0")/advisor-crate.sh" 6174 \
    revise_on_a_ledger_file_still_blocks \
    revise_on_a_file_in_the_clipped_diff_still_blocks \
    a_finding_on_a_file_that_the_earlier_advice_named_is_passed_on \
    a_finding_on_a_shell_created_file_in_the_cut_middle_is_passed_on \
    a_file_seen_only_in_git_diff_output_is_passed_on \
    a_cut_diff_names_each_file_and_no_line_of_a_file_does \
    a_revise_that_asks_for_unrelated_work_is_dropped \
    a_finding_on_a_file_named_like_a_word_of_the_packet_is_dropped \
    a_finding_on_a_part_of_a_shown_path_is_dropped \
    a_finding_on_a_name_that_git_escapes_is_passed_on \
    a_short_packet_makes_only_what_it_holds_related \
    a_diff_line_names_its_files_whole \
    a_ledger_entry_names_its_files_whole \
    a_name_that_git_escapes_is_read_as_it_is_and_as_it_is_spelled \
    a_text_names_a_path_only_as_a_whole \
    a_path_is_compared_as_git_names_it \
    a_finding_keeps_its_literal_repository_prefix \
    a_displayed_patch_directive_names_the_entire_field \
    a_dotted_prior_advice_path_identifies_the_file \
    an_ambiguous_clipped_rename_names_only_its_two_files \
    an_omitted_step_cannot_supply_a_word_of_the_stop_question \
    clipped_prior_advice_cannot_supply_a_word_of_the_stuck_question
