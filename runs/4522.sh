#!/bin/bash
# Run script for tracker #4522 (work package advisor/other: #3899, #3980 to #3985, #3988, #3990, #4182, #4240).
# est_minutes=7 needs=none platform=linux scope=shared kit=none tools=python3.11
# The answer gate of the three Macs and the quality kit of the packed pair, each against stand-in stages:
# no model, no GPU, no network. It does not show that a folder on a real Mac holds the published file.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4522 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python "tokenizers<0.24" || exit 1
# The tests write over the files they copy, and the runner's checkout is read only.
copy_source . || exit 1
cd "$fixture/source"
tests=()
add() { # FILE NAME...: tests of tests/test_FILE.py
    local file=$1 name
    shift
    for name in "$@"; do tests+=("tests/test_$file.py::test_$name"); done
}
# #3899
add advisor_stage_answers what_would_waste_the_night_is_refused_first \
    a_stop_set_without_the_end_of_a_turn_is_refused_first one_stop_token_that_ends_a_turn_is_enough \
    a_top_level_stop_token_hides_the_one_of_text_config \
    earlier_answers_without_the_end_of_a_turn_start_no_stage
add advisor_answer_gate answers_that_could_not_end_at_the_end_of_a_turn_are_refused \
    a_stage_0_without_its_stop_tokens_is_asked_nothing three_stages_give_the_120_recorded_answers
# #3980, #3990, #4182: a later reference
add advisor_quality_controls every_row_of_a_later_reference_is_checked
add advisor_quality_recovery second_file_must_repeat_original add_preserves_rejection \
    stop_before_last_token digest_values_must_exist add_recovers_after_interrupted_manifest_write
# #3981, #3982, #3983: the question sent, the memory samples, the ledger
add advisor_quality_controls the_question_that_was_sent_is_the_sealed_one \
    samples_without_a_number_are_no_samples another_block_does_not_lend_its_memory_samples \
    a_torn_ledger_is_named_and_its_whole_lines_stand a_ledger_with_a_damaged_line_inside_is_a_fault
add advisor_quality_recovery wrong_counter_header damage_to_ledger_structure
# #3984, #4240: the pack reading
add advisor_quality_controls a_bad_pack_reading_starts_neither_half
add advisor_quality_recovery new_failed_pack_invalidates_old pack_repair_in_the_documented_folder
add rv4_probe a_reading_refused_by_a_busy_lane_does_not_bar_the_verdict
# #3985: the end of a hold
add advisor_quality_controls a_slow_link_starts_no_half_after_its_time \
    the_boxes_end_a_block_and_give_their_locks_back_without_the_host \
    windows_lanes_expire_during_order_transfer windows_owner_reaps_children_before_release
# #3988: one program for both verdicts
add advisor_quality_controls both_verdicts_are_of_one_program a_night_without_its_gate_is_open
# A name that is gone makes pytest fail, so a renamed test cannot pass this run unnoticed. A skipped one
# proves nothing: off Linux the stand-in stages do not run, so there this script fails.
run_pytest 60 "${tests[@]}"
finish_run
