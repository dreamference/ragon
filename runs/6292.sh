#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.11
# covers: a thread move stopped by Ctrl-C during the removal restores the owner's home; one that is killed there leaves a manifest that --restore undoes it from, and a second run says so.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6292 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
cd "$RUN_REPO"
prepare_run_python
run_pytest 3 tests/test_accounts_thread_move.py -k "test_ctrl_c_during_the_removal_restores_the_owners_home or test_a_move_killed_during_the_removal_is_named_and_can_be_restored"
finish_run
