#!/usr/bin/env bash
# est_minutes=4
# Server start settings, context length and status: the saved drafter stays with its model, a named
# drafter is fetched at its own commit, the node lists the context it holds, a busy server is not
# called starting, and a container of another image is not a recipe match. No model, engine or
# container is started. Needs the development Python environment.
set -euo pipefail

cd "$(dirname "$0")/.."
head=$(git rev-parse HEAD)
platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)
work=$(mktemp -d)
finish() {
    local status=$? result=FAIL
    if (( status == 0 )); then result=PASS; fi
    rm -rf -- "$work"
    echo "RUN-RESULT issue=4935 result=$result platform=$platform head=$head needs=none"
    if (( status != 0 )); then exit 1; fi
}
trap finish EXIT

python -m pytest -q -rA --basetemp "$work/pytest" \
    tests/test_cli_controller_server_start.py \
    tests/test_launch_recipes.py \
    tests/test_server_start_refusals.py \
    tests/test_cli_controller_inspection.py \
    tests/test_sglang_phase_merge.py \
    tests/test_server_status_busy.py \
    tests/test_sglang_served_context.py > "$work/pytest.log" || { tail -n 60 "$work/pytest.log"; exit 1; }
tail -n 1 "$work/pytest.log"

# The cases of the package itself ran, and none of them was skipped.
for name in \
    test_the_saved_drafter_is_not_given_to_another_model \
    test_a_named_drafter_is_not_launched_at_the_replaced_drafters_commit \
    test_a_named_drafter_is_checked_at_its_own_commit_and_the_recipes_is_left_out \
    test_an_engine_that_takes_only_its_recipes_drafter_says_so_and_fetches_no_other \
    test_a_container_of_another_image_than_the_recipes_is_not_a_recipe_match \
    test_a_server_with_requests_in_hand_is_busy_and_not_starting \
    test_without_the_servers_own_word_a_slow_answer_is_not_busy \
    test_a_docker_that_does_not_answer_does_not_hold_the_status \
    test_the_model_list_names_the_smaller_of_the_setting_and_the_pool \
    test_a_start_whose_pool_is_smaller_than_the_setting_says_it_once; do
    grep -Eq "^PASSED .*::$name(\[|$)" "$work/pytest.log" || { echo "did not pass: $name"; exit 1; }
done
