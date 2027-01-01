#!/usr/bin/env bash
# est_minutes=5
# needs=none
# Adapter library without the right to make symbolic links, and with overlapping starts. No model,
# engine or container is started. Needs the development Python environment; run it with Git Bash on
# Windows, where the ordinary account's own refusal of a link takes the place of the stand-in.
set -euo pipefail

cd "$(dirname "$0")/.."
head=$(git rev-parse HEAD)
platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)
work=$(mktemp -d)
finish() {
    local status=$? result=FAIL
    if (( status == 0 )); then result=PASS; fi
    rm -rf -- "$work"
    echo "RUN-RESULT issue=4932 result=$result platform=$platform head=$head needs=none"
    if (( status != 0 )); then exit 1; fi
}
trap finish EXIT

# By file, not by name: a renamed test cannot drop out of the proof unseen.
python -m pytest -q -rs --basetemp "$work/pytest" \
    tests/test_adapter_serving.py \
    tests/test_adapter_remove_withdraws.py \
    tests/test_adapter_refusal_branches.py \
    tests/test_server_renamed_container.py \
    tests/test_file_lock.py \
    tests/test_model_gate_claude.py | tee "$work/pytest.log"

# The cases of the package itself ran, and none of them was skipped on every kind of library.
python -m pytest -q -rA --basetemp "$work/named" \
    tests/test_adapter_serving.py tests/test_adapter_remove_withdraws.py \
    tests/test_front_door_gate.py -k \
    "without_the_symlink_privilege_gets_its_adapters or cannot_be_listed or names_no_files \
    or after_a_full_disk or dies_while_it_copies or stays_whole_from_its_preparation \
    or cannot_open_the_lock or base_only_engine or in_another_living_process \
    or an_adapter_that_a_start_listed_during_its_removal_is_refused_too \
    or a_removal_says_when_a_list_may_name_the_adapter_after_all \
    or a_start_writes_the_gates_list_or_removes_it \
    or a_name_the_engine_serves_since_the_kept_list_is_no_404 \
    or a_messages_request_for_a_name_served_since_the_kept_list_is_no_404 \
    or an_engine_that_does_not_answer_is_no_proof_that_an_adapter_is_absent \
    or a_failed_question_makes_no_404_of_a_models_name \
    or a_failed_question_makes_no_404_of_a_messages_request \
    or a_name_loaded_right_after_its_404_is_found_at_once \
    or an_answer_to_an_earlier_question_is_no_404_for_a_request_that_waited_for_it \
    or wrong_names_in_a_row_are_no_more_than_one_question_an_interval \
    or many_wrong_names_at_once_share_their_questions \
    or many_names_while_the_engine_does_not_answer_share_their_questions \
    or a_start_interrupted_as_it_writes_its_list_leaves_none_without_an_engine \
    or whoever_comes_after_a_killed_start_withdraws_the_list_no_engine_has \
    or a_killed_start_of_the_base_alone_leaves_no_list_of_the_engine_it_removed \
    or the_list_of_a_killed_start_is_known_after_an_adapter_was_taken_off_it \
    or a_silent_docker_leaves_a_killed_starts_list_to_the_command_after \
    or a_killed_start_whose_engine_runs_keeps_its_list \
    or the_list_of_a_start_that_still_runs_is_left_to_it \
    or a_start_that_ended_well_has_nothing_of_its_list_in_question \
    or a_name_served_later_than_the_last_question_is_found_by_the_next \
    or a_start_that_has_not_taken_the_port_changes_nothing_of_the_engine_on_it \
    or a_start_that_breaks_off_before_it_has_the_port_leaves_the_running_engine_its_adapters \
    or a_start_that_breaks_off_after_it_took_the_port_leaves_no_list_of_an_engine_that_is_gone \
    or an_engine_whose_gate_did_not_start_has_no_adapters_and_no_list \
    or a_list_that_cannot_be_written_once_the_port_is_taken_has_the_base_served_alone \
    or a_link_found_at_the_wanted_name_stays_the_users \
    or a_second_home_never_takes_over_the_link_of_a_living_start \
    or the_list_from_before_the_ports_does_not_hold_its_names_for_ever \
    or a_name_no_header_can_carry_is_refused_while_the_known_engine_is_down \
    or a_restarted_gate_with_a_held_engine_leaves_messages_to_the_nodes" \
    | tee "$work/named.log"
for name in \
    test_an_account_without_the_symlink_privilege_gets_its_adapters \
    test_a_folder_that_cannot_be_listed_is_still_published_whole \
    test_an_adapter_that_names_no_files_is_not_published_as_an_empty_folder \
    test_a_start_after_a_full_disk_serves_the_adapters_again \
    test_a_start_that_dies_while_it_copies_leaves_the_published_adapters_whole \
    test_an_engines_library_stays_whole_from_its_preparation_to_its_removal \
    test_a_start_that_cannot_open_the_lock_stops_advertising_the_adapters \
    test_the_gate_of_a_base_only_engine_reads_no_list_an_earlier_start_left \
    test_a_second_start_leaves_the_list_of_a_start_in_another_living_process \
    test_an_adapter_that_a_start_listed_during_its_removal_is_refused_too \
    test_a_removal_says_when_a_list_may_name_the_adapter_after_all \
    test_a_start_writes_the_gates_list_or_removes_it \
    test_a_name_the_engine_serves_since_the_kept_list_is_no_404 \
    test_a_messages_request_for_a_name_served_since_the_kept_list_is_no_404 \
    test_an_engine_that_does_not_answer_is_no_proof_that_an_adapter_is_absent \
    test_a_failed_question_makes_no_404_of_a_models_name \
    test_a_failed_question_makes_no_404_of_a_messages_request \
    test_a_name_loaded_right_after_its_404_is_found_at_once \
    test_an_answer_to_an_earlier_question_is_no_404_for_a_request_that_waited_for_it \
    test_wrong_names_in_a_row_are_no_more_than_one_question_an_interval \
    test_many_wrong_names_at_once_share_their_questions \
    test_many_names_while_the_engine_does_not_answer_share_their_questions \
    test_a_start_interrupted_as_it_writes_its_list_leaves_none_without_an_engine \
    test_whoever_comes_after_a_killed_start_withdraws_the_list_no_engine_has \
    test_a_killed_start_of_the_base_alone_leaves_no_list_of_the_engine_it_removed \
    test_the_list_of_a_killed_start_is_known_after_an_adapter_was_taken_off_it \
    test_a_silent_docker_leaves_a_killed_starts_list_to_the_command_after \
    test_a_killed_start_whose_engine_runs_keeps_its_list \
    test_the_list_of_a_start_that_still_runs_is_left_to_it \
    test_a_start_that_ended_well_has_nothing_of_its_list_in_question \
    test_a_name_served_later_than_the_last_question_is_found_by_the_next \
    test_a_start_that_has_not_taken_the_port_changes_nothing_of_the_engine_on_it \
    test_a_start_that_breaks_off_before_it_has_the_port_leaves_the_running_engine_its_adapters \
    test_a_start_that_breaks_off_after_it_took_the_port_leaves_no_list_of_an_engine_that_is_gone \
    test_an_engine_whose_gate_did_not_start_has_no_adapters_and_no_list \
    test_a_list_that_cannot_be_written_once_the_port_is_taken_has_the_base_served_alone \
    test_a_link_found_at_the_wanted_name_stays_the_users \
    test_a_second_home_never_takes_over_the_link_of_a_living_start \
    test_the_list_from_before_the_ports_does_not_hold_its_names_for_ever \
    test_a_name_no_header_can_carry_is_refused_while_the_known_engine_is_down \
    test_a_restarted_gate_with_a_held_engine_leaves_messages_to_the_nodes; do
    grep -Eq "^PASSED .*::$name(\[|$)" "$work/named.log" || { echo "did not pass: $name"; exit 1; }
done
