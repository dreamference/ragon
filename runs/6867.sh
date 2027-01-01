#!/usr/bin/env bash
# Tracker #6867: an error sentence never passes the live messenger check, a check that breaks reports itself,
# a missed night stays visible, and only the bridge that answered, of the tested build, counts. The real suites,
# runner and trigger over stand-ins; no account or network.
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none tools=python3,git
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6867 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 128 tests/test_messenger_live_verdicts.py
run_pytest 4 \
    tests/test_auth_e2e_discord.py::test_another_sentence_of_the_bridge_is_a_failure_at_once \
    tests/test_auth_e2e_discord.py::test_the_status_line_and_a_growing_draft_are_not_the_answer
run_pytest 9 \
    tests/test_auth_e2e_script.py::test_an_earlier_runs_e11_is_not_this_runs_pass \
    tests/test_auth_e2e_script.py::test_a_persons_e11_counts_for_the_version_it_names \
    tests/test_messenger_acceptance.py::test_kakaos_error_sentence_is_not_an_outcome
run_pytest 7 tests/test_phone_qa.py::test_matrix_live_check_names_the_bridges_error_at_once
finish_run
