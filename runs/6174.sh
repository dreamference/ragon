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
    a_cut_diff_names_each_file_and_no_line_of_a_file_does \
    a_revise_that_asks_for_unrelated_work_is_dropped
