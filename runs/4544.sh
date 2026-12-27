#!/bin/bash
# Run script for tracker #4544 (work package: the site assistant, #2856 and #4220). est_minutes=3
# Asks Assistant.answer about the real English pages with a stand-in model: no model server, no
# browser, no network. It does not show how often a real model answers, or answers well.
#   bash runs/4544.sh            RAGON_TEST_PYTHON names the Python that has pytest
set -u
cd "$(dirname "$0")/.." || exit 1
python="${RAGON_TEST_PYTHON:-python3}"
result=PASS
platform="$(uname -s | tr '[:upper:]' '[:lower:]')"
[ "$platform" = darwin ] && platform=mac
head="$(git rev-parse HEAD 2>/dev/null || echo "${RAGON_RUN_HEAD:-unknown}")"
tests=()
for name in \
    no_unfilled_place_enters_the_index \
    the_passages_follow_the_builders_values \
    a_question_on_the_price_gets_both_halves \
    no_word_of_the_model_is_ever_shown \
    prices_are_compared_as_values_by_plan_and_period_in_every_language \
    a_translation_with_a_wrong_price_falls_back_to_english \
    a_translation_with_swapped_digits_in_a_measurement_falls_back_to_english \
    a_price_with_a_sign_or_a_unit_falls_back_to_english \
    the_hardware_answers_are_quoted_in_telugu \
    a_plus_stands_only_for_a_lower_bound_of_memory \
    only_a_written_yes_with_the_passages_number_lets_it_through \
    a_yes_with_anything_in_it_out_of_place_is_no_yes \
    a_check_that_was_cut_off_or_overruled_shows_nothing; do
    tests+=("tests/test_site_assistant.py::test_$name")
done
# A name that is gone makes pytest fail, so a renamed test cannot pass this run unnoticed.
"$python" -m pytest -q -p no:cacheprovider "${tests[@]}" || result=FAIL
echo "RUN-RESULT issue=4544 result=$result platform=$platform head=$head needs=none"
[ "$result" = PASS ]
