#!/usr/bin/env bash
# Tracker #6749: a primary move whose last step could not switch the new primary's services says so and leaves no
# copies of the accounts behind. Four mocked nodes in temporary homes; no account, service or network.
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6749 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 3 \
    tests/test_move_primary.py::test_a_role_switch_that_fails_at_the_seal_is_reported_and_leaves_no_copies \
    tests/test_move_primary.py::test_the_move_hands_everything_to_the_new_primary_and_every_secondary_follows
finish_run
