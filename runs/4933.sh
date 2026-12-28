#!/usr/bin/env bash
# est_minutes=5
# One start at a time on a port (two real processes, one of them killed), stale patched engine files,
# and an install that refuses what the engine would refuse at load. No model, engine or container is
# started. Needs the development Python environment; on Windows run it with Git Bash.
set -euo pipefail

cd "$(dirname "$0")/.."
head=$(git rev-parse HEAD)
platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)
work=$(mktemp -d)
finish() {
    local status=$? result=FAIL
    if (( status == 0 )); then result=PASS; fi
    rm -rf -- "$work"
    echo "RUN-RESULT issue=4933 result=$result platform=$platform head=$head needs=none"
    if (( status != 0 )); then exit 1; fi
}
trap finish EXIT

# By file, not by name: a renamed test cannot drop out of the proof unseen.
python -m pytest -q -rA --basetemp "$work/pytest" \
    tests/test_adapter_serving.py \
    tests/test_adapter_engine_refusals.py \
    tests/test_engine_file_patch_branches.py > "$work/pytest.log" || {
    tail -n 60 "$work/pytest.log"
    exit 1
}
tail -n 1 "$work/pytest.log"

# The cases of the package itself ran, and none of them was skipped.
for name in \
    test_a_second_start_on_a_port_ends_before_it_changes_anything \
    test_a_second_start_on_a_port_goes_on_once_the_first_has_ended \
    test_a_killed_start_leaves_its_port_to_the_next_one \
    test_a_start_does_not_keep_the_one_of_another_port_waiting \
    test_a_start_that_took_a_removed_start_file_takes_the_new_one \
    test_a_start_that_cannot_lock_its_port_ends_before_it_changes_anything \
    test_a_start_file_that_is_no_text_stops_no_start \
    test_a_list_named_beside_bytes_that_are_no_text_is_still_in_question \
    test_a_start_file_that_was_locked_and_not_kept_is_closed \
    test_install_refuses_what_ragon_serve_refuses_at_load \
    test_install_takes_what_ragon_serve_loads \
    test_install_refuses_what_sglang_refuses_at_load \
    test_install_takes_what_sglang_loads \
    test_sglang_alone_refuses_tokens_beyond_the_bases_vocabulary \
    test_an_engine_with_no_known_refusals_takes_any_adapter \
    test_the_drafters_configuration_is_checked_as_the_adapters \
    test_the_command_checks_for_the_configured_engine \
    test_a_start_leaves_out_an_installed_adapter_the_engine_refuses \
    test_a_start_asks_about_the_drafter_only_when_it_has_one \
    test_a_start_without_a_drafter_still_leaves_out_what_the_engine_refuses \
    test_a_start_serves_an_adapter_by_the_rules_of_its_own_engine \
    test_ragon_serve_without_the_feature_leaves_the_rules_to_sglang \
    test_a_node_tells_the_sender_which_adapter_its_engine_refuses \
    test_a_patched_file_that_is_not_what_would_be_written_now_is_made_again \
    test_a_differing_patched_file_that_cannot_be_made_again_stops_the_launch \
    test_a_patched_file_already_written_is_not_copied_out_again \
    test_the_list_of_a_start_that_still_runs_is_left_to_it \
    test_whoever_comes_after_a_killed_start_withdraws_the_list_no_engine_has \
    test_a_silent_docker_leaves_a_killed_starts_list_to_the_command_after; do
    grep -Eq "^PASSED .*::$name(\[|$)" "$work/pytest.log" || { echo "did not pass: $name"; exit 1; }
done
