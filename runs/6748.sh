#!/usr/bin/env bash
# Tracker #6748: a primary move pins the new primary's CA on every follower and switches each accounts service,
# and a roll back takes both back. Four mocked nodes in temporary homes; no account, service or network.
# est_minutes=2 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6748 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 5 \
    tests/test_move_primary.py::test_a_move_pins_the_new_primarys_ca_and_switches_every_accounts_service \
    tests/test_move_primary.py::test_a_roll_back_puts_the_accounts_services_and_the_pinned_ca_back \
    tests/test_move_primary.py::test_a_follower_whose_ca_or_services_are_not_done_gets_a_manual_step \
    tests/test_move_primary.py::test_a_new_primary_without_a_ca_leaves_every_follower_a_manual_step
finish_run
