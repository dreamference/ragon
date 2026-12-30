#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none tools=git,python3.11,pytest
# The gate loads an adapter again into an engine that restarted without it.
# No model, engine or container is started. Needs the development Python environment.
set -euo pipefail

cd "${RUN_REPO:-$(dirname "$0")/..}"
head=${RUN_HEAD:-$(git rev-parse HEAD)}
platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)
work=$(mktemp -d)
finish() {
    local status=$? result=FAIL
    if (( status == 0 )); then result=PASS; fi
    rm -rf -- "$work"
    echo "RUN-RESULT issue=6033 result=$result platform=$platform head=$head needs=none"
    if (( status != 0 )); then exit 1; fi
}
trap finish EXIT

python -m pytest -q -rA --basetemp "$work/pytest" \
    tests/test_adapter_serving.py \
    tests/test_model_gate_adapter_branches.py \
    tests/test_vllm_server_review.py | tee "$work/pytest.log"

# A skipped, renamed or expected-to-fail test is no proof, nor is a parameter set that did not run.
while read -r wanted name; do
    passed=$(grep -Ec "^PASSED .*::$name(\[|$)" "$work/pytest.log" || true)
    if (( passed != wanted )); then echo "$name: $passed of $wanted passed"; exit 1; fi
done <<'NAMES'
1 test_engine_restart_reloads_on_demand_adapter
1 test_after_an_engine_restart_room_is_made_from_what_the_new_engine_holds
1 test_an_adapter_the_restarted_engine_was_given_is_not_loaded_again
1 test_an_adapter_is_not_sent_to_an_engine_that_does_not_say_what_it_holds
1 test_a_loaded_adapter_does_not_wait_behind_another_adapters_load
1 test_concurrent_first_requests_for_an_adapter_wait_on_one_load
12 test_an_unusable_list_of_models_is_a_503_and_nothing_is_sent
1 test_an_engine_with_an_empty_list_is_given_the_adapter
26 test_an_answer_that_is_no_list_of_models_does_not_say_what_the_engine_holds
4 test_a_list_without_adapters_is_an_engine_that_holds_none
2 test_an_unusable_first_answer_is_final_and_does_not_wait_for_a_load
2 test_an_engine_that_accepts_and_says_nothing_is_given_up_on
1 test_the_wait_for_another_adapters_load_is_inside_the_deadline
2 test_the_deadline_is_not_renewed_for_the_question_under_the_lock
1 test_a_load_may_take_longer_than_the_question
1 test_an_unload_the_engine_refuses_is_a_503_and_no_load
1 test_an_unlisted_adapter_the_engine_keeps_still_takes_its_place
3 test_an_unload_that_did_not_happen_frees_no_place
1 test_after_a_refused_unload_the_next_load_tries_another_adapter
1 test_an_adapter_that_made_room_is_loaded_again_when_it_is_asked_for
1 test_the_answer_comes_from_the_weights_of_the_adapter_that_was_asked_for
6 test_an_unload_answer_that_ends_early_is_a_503_and_no_load
6 test_a_load_answer_that_ends_early_is_a_503_and_nothing_is_generated
6 test_a_list_of_models_that_ends_early_is_a_503_and_nothing_is_sent
3 test_a_whole_answer_without_a_body_is_a_success
14 test_an_answer_that_does_not_reach_its_end_is_no_answer
6 test_a_whole_answer_is_read_in_every_framing
3 test_the_public_list_without_a_list_of_models_is_that_of_an_unreadable_answer
1 test_an_engine_list_that_cannot_be_read_lists_no_models
1 test_a_request_for_the_base_goes_through_unchanged
NAMES
