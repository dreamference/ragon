#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 4965 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
prepare_run_python
tests=(
    # Pages with the panel on, against the limit in the repository
    test_the_published_pages_with_the_panel_fit_the_real_size_budget
    # Prices, measurements, bounds and counts that a translation or an answer may not change
    test_a_translation_with_a_wrong_price_falls_back_to_english
    test_yes_or_no_question_checks_refuse_opposite_answers
    test_two_numbers_side_by_side_are_not_read_as_one
    test_a_measurement_given_to_the_wrong_thing_is_refused
    test_a_figure_keeps_its_product_with_an_unnamed_baseline
    test_a_front_page_with_two_swapped_measurements_falls_back_to_english
    test_a_benchmark_bar_under_another_product_falls_back_to_english
    test_a_bar_that_names_another_machine_falls_back_to_english
    test_every_measured_row_and_bar_of_the_site_is_in_the_list
    test_no_row_of_the_site_gives_its_figures_to_another_product
    test_two_counts_given_to_the_wrong_nouns_are_refused
    test_a_least_version_or_size_may_be_written_with_a_sign_or_in_words
    test_the_telugu_installation_answer_is_shown_in_telugu
    test_the_telugu_mac_clause_does_not_hide_another_figure
    # The start, and the passages the search and the plans bring along
    test_a_missing_section_stops_the_start_with_one_line
    test_the_typed_statements_match_the_pages
    test_ui_windows_heading_and_platform_synonyms_are_not_hidden_by_scopes
    test_plans_companion_requires_both_halves_and_unlimited_users_pairs_with_sizing
    test_a_footnote_between_two_tables_without_a_second_intro_stays_with_its_table
    test_the_guide_gives_the_number_of_passages_the_search_adds
)
run_pytest 155 "${tests[@]/#/tests/test_site_assistant.py::}"
finish_run
