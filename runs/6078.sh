#!/bin/bash
# Run script for tracker #6078: a failed Windows setup says that its stage stays registered, and how to go on (simulated services).
# est_minutes=2 needs=none platform=linux scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6078 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
prepare_run_python || exit 1
# The runner's checkout is read only.
copy_source . || exit 1
cd "$fixture/source"
command=tests/test_advisor_command.py
run_pytest 14 "$command::test_failed_first_windows_setup_explains_retained_registration" \
    "$command::test_second_windows_setup_reuses_registration_after_first_load_fails" \
    "$command::test_a_windows_setup_whose_undo_fails_says_that_the_stage_stays_registered" \
    "$command::test_a_windows_setup_cut_off_after_registration_restores_the_model_server" \
    "$command::test_a_windows_start_that_did_not_end_well_leaves_nothing_set_up" \
    "$command::test_a_windows_setup_whose_last_look_fails_gives_both_ways_on" \
    "$command::test_a_windows_setup_whose_last_look_fails_after_a_failed_undo_gives_both_ways_on"
finish_run
