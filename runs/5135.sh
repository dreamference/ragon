#!/bin/bash
# Run script for tracker #5135: the Ask evaluation reads a refusal or a question back in the nightly wording as one
# and a [n] after the full stop as that sentence's citation, which hides no bare URL; a human check is not a numbered
# source.
# est_minutes=10 needs=none platform=linux scope=shared kit=none tools=cargo
# The real grader over answers kept from the nightly runs: no model, no GPU, no network.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5135 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python Pillow || exit 1
# The runner's checkout is read only.
copy_source . || exit 1
cd "$fixture/source"
file=tests/test_ask_evals.py
run_pytest 34 "$file::test_a_nightly_refusal_or_question_back_passes_its_scenario" \
    "$file::test_an_answer_that_neither_refuses_nor_asks_back_stays_answered" \
    "$file::test_a_marker_after_the_full_stop_cites_the_sentence_before_it" \
    "$file::test_a_marker_after_the_full_stop_does_not_borrow_an_unrelated_sentence" \
    "$file::test_a_marker_after_the_full_stop_does_not_hide_a_forbidden_bare_url"
for name in fetch::tests::a_human_check_is_said_not_to_be_the_page \
    fetch::tests::a_page_that_is_about_human_checks_is_read_as_a_page \
    read::tests::a_human_check_is_not_numbered_as_a_source; do
    cargo test --release --manifest-path ragon-web-rs/Cargo.toml -j 8 --lib "$name" -- --exact \
        > "$fixture/cargo.log" 2>&1 || { tail -n 30 "$fixture/cargo.log"; exit 1; }
    expect_cargo_pass "$fixture/cargo.log" "$name"
done
finish_run
