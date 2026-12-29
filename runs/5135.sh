#!/bin/bash
# Run script for tracker #5135: the Ask evaluation reads a refusal or a question back in the nightly wording as one.
# est_minutes=2 needs=none platform=linux scope=shared kit=none
# The real grader over answers kept from the nightly runs: no model, no GPU, no network.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5135 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python Pillow || exit 1
# The runner's checkout is read only.
copy_source . || exit 1
cd "$fixture/source"
file=tests/test_ask_evals.py
run_pytest 24 "$file::test_a_nightly_refusal_or_question_back_passes_its_scenario" \
    "$file::test_an_answer_that_neither_refuses_nor_asks_back_stays_answered"
finish_run
