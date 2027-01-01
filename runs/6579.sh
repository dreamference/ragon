#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none tools=python3.11
# covers: The live messenger test confirms the primary at its first sign-in, and a refusal shows no text of the program.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6579 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
prepare_run_python
cd "$RUN_REPO"
run_pytest 8 \
    tests/test_messenger_live.py::test_a_first_sign_in_confirms_the_primary_where_ragon_asks_for_it \
    tests/test_messenger_live.py::test_a_refused_sign_in_says_whether_a_fingerprint_was_supplied_and_nothing_else \
    tests/test_messenger_live.py::test_a_sign_in_that_does_not_end_names_nobody \
    tests/test_messenger_live.py::test_a_command_before_the_sign_in_that_does_not_end_shows_nothing_of_itself \
    tests/test_messenger_live.py::test_an_unpaired_sender_signs_in_asks_for_a_code_sends_it_and_waits
finish_run
